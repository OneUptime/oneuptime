# Hosts

Fügen Sie OneUptime mit einem einzigen Befehl einen Linux-, Windows- oder macOS-Rechner hinzu. Der Befehl installiert den OpenTelemetry Collector auf dem Host, und OneUptime sendet dem Collector seine Konfiguration und hält sie aktuell: Es gibt keine `config.yaml`, die Sie schreiben, auf jeden Host kopieren oder abgleichen müssten. Um zu ändern, was Ihre Hosts erfassen, bearbeiten Sie eine Collector-Konfiguration einmal, und jeder Host, für den sie gilt, erhält die Änderung innerhalb von zwei Minuten.

:::cards
- [Einen Host hinzufügen](#einen-host-hinzufügen): Ein Befehl unter Linux, Windows oder macOS.
- [Sehen, welche Hosts Aufmerksamkeit erfordern](#sehen-welche-hosts-aufmerksamkeit-erfordern): Zuerst, was defekt ist, dann die Integrität, CPU, Arbeitsspeicher und Datenträger jedes Hosts.
- [Ändern, was Hosts erfassen](#ändern-was-hosts-erfassen): Collector-Konfigurationen nach System und Beschriftung, jede Version aufbewahrt.
- [Den Collector eines Hosts prüfen](#den-collector-eines-hosts-prüfen): Die Konfiguration, die er ausführt, ihre Version und warum eine Konfiguration nicht gestartet ist.
- [Was eine Konfiguration darf](#was-eine-konfiguration-darf): Den Host lesen und nur an diese OneUptime-Instanz senden.
:::

## So funktioniert es

Der Befehl installiert zwei Programme aus den Releases des OpenTelemetry Collector, jedes geprüft gegen den SHA-256, den sein Release veröffentlicht: `otelcol-contrib`, den Collector, der den Host liest, und `opampsupervisor`, der den Collector ausführt und ihn bei der Konfiguration hält, die OneUptime über OpAMP sendet, das OpenTelemetry Agent Management Protocol. Beide laufen als Dienst `oneuptime-collector`.

```mermaid title="Ein Befehl, dann hält OneUptime den Host konfiguriert"
flowchart TB
    command["Der Installationsbefehl<br/>auf dem Host"] --> supervisor["opampsupervisor"]
    supervisor -->|"fragt nach seiner Konfiguration<br/>alle 2 Minuten"| oneuptime["OneUptime"]
    oneuptime -->|"die Konfiguration,<br/>die der Host ausführt"| supervisor
    supervisor --> collector["otelcol-contrib"]
    collector -->|"OTLP über HTTPS"| oneuptime
```

Der Supervisor fragt OneUptime etwa alle 2 Minuten mit Ihrem Ingestion-Schlüssel nach der Konfiguration des Hosts und meldet, welche Konfiguration der Host ausführt und ob sie gestartet ist. Der Host wird unter **Hosts** registriert, sobald sich der Supervisor zum ersten Mal verbindet, benannt nach seinem Hostnamen, und seine Seiten füllen sich, während seine Metriken und Logs eintreffen.

Jeder Host führt eine Konfiguration aus, gewählt in dieser Reihenfolge:

| Der Host führt aus | Wann |
| --- | --- |
| Die Konfiguration, die auf seiner Seite **Collector** für ihn ausgewählt wurde | Jemand hat eine ausgewählt. |
| Die erste der **Collector-Konfigurationen**, die für ihn gilt | Eine Konfiguration gilt, wenn sie für das System des Hosts ist und, falls sie Beschriftungen nennt, der Host eine davon hat. |
| Den OneUptime-Standard für sein System | Keine Konfiguration gilt. |

Der OneUptime-Standard liest auf jedem System CPU, Arbeitsspeicher, Datenträger, Dateisysteme, Netzwerk und Prozesse; unter Linux das Journal und systemd-Units, wo der Host sie hat; unter Windows die Ereignisprotokolle System, Application und Security, die Protokolle von Sysmon, Microsoft Defender und PowerShell, wo der Host sie hat, sowie die Windows-Dienste; und unter macOS die Install- und WLAN-Logs in `/var/log`. Auf einem Domänencontroller liest er auch die Ereignisprotokolle und Zahlen des Verzeichnisses. Er lässt die Dateisysteme aus, die konstruktionsbedingt voll sind, etwa snap-Pakete und `/dev` unter macOS, sodass sie die Vorlage High Filesystem Usage nie dauerhaft auslösen. Er folgt den Releases von OneUptime, sodass ein Host mit dem Standard die Verbesserungen von OneUptime daran erhält.

## Bevor Sie beginnen

- Einen Ingestion-Schlüssel. **Host hinzufügen** erstellt einen für Sie, oder wählen Sie einen, den Sie unter **Projekteinstellungen → Telemetrie & APM → Ingestion-Schlüssel** angelegt haben.
- Administratorrechte auf dem Host: `sudo` unter Linux und macOS, PowerShell als Administrator unter Windows.
- Linux mit systemd, Windows 10 oder Windows Server 2019 und neuer, oder macOS auf Apple Silicon oder Intel.
- Ausgehendes HTTPS vom Host zu Ihrer OneUptime-URL, direkt oder über einen Proxy.

## Einen Host hinzufügen

:::steps
### Host hinzufügen öffnen

Öffnen Sie **Produkte → Infrastruktur → Hosts** und wählen Sie **Host hinzufügen**. Wählen Sie, was auf dem Host läuft: Linux, Windows oder macOS. Die Knoten eines Kubernetes-Clusters überwacht stattdessen der [Kubernetes Agent](/docs/telemetry/kubernetes-agent). Android-Kiosks, POS-Terminals und Handhelds nutzen den [Android-Agent](/docs/telemetry/android-agent).

### Einen Ingestion-Schlüssel wählen

Wählen Sie einen Schlüssel oder erstellen Sie einen im Dialog. Der Befehl unten setzt ihn ein.

### Den Befehl auf dem Host ausführen

Kopieren Sie den Befehl aus dem Dialog und führen Sie ihn auf dem Host aus. Das dauert etwa eine Minute. Dies sind dieselben Befehle, mit Ihrer OneUptime-URL und Ihrem Schlüssel an Stelle der Beispiele:

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY
```
@tab Windows
```powershell
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12; & ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Url 'https://oneuptime.com' -Key 'YOUR_INGESTION_KEY'
```
:::

Jede OneUptime-Instanz stellt ihre eigenen Installer bereit, sodass eine selbst gehostete Instanz den Installer ihres eigenen Releases ausgibt: Ersetzen Sie `https://oneuptime.com` an beiden Stellen durch Ihre URL.

### Auf den Host warten

Der letzte Schritt des Dialogs verfolgt den Host: Er zeigt an, wann sich der Host verbindet und wann seine ersten Daten eintreffen, meist innerhalb einer Minute, mit einem Link zum Host. Meldet der Collector des Hosts ein Problem, etwa eine Konfiguration, die nicht gestartet ist, nennt der Schritt es, mit einem Link zur Seite **Collector** des Hosts. Hat sich der Host nach ein paar Minuten nicht verbunden oder keine Daten gesendet, sagt der Schritt, was zu prüfen ist, mit dem Befehl, der das Log des Collectors auf dem Host liest. In der Liste erscheint er als **Wird gestartet**, bis seine ersten Metriken eintreffen, danach mit seiner Integrität, **Fehlerfrei**, wenn nichts an ihm geprüft werden muss, und dem Collector im Zustand **Wird ausgeführt**. Die Seite **Topologie** des Hosts zeichnet als eine Karte, was auf ihm läuft, was ihn aufruft und was er aufruft: siehe [Topologie](/docs/telemetry/topology#die-eigene-karte-einer-ressource-öffnen).
:::

## Was als Host zählt

Die Liste **Hosts** zeigt die Rechner, die ihre eigene Telemetrie über einen Collector auf dem Rechner senden. Auch andere Telemetrie nennt einen Rechner in `host.name`, fügt aber nie einen Host hinzu:

- die eines Docker- oder Podman-Hosts, die `container.runtime` trägt: Sie steht unter **Docker** oder **Podman**;
- die eines Kubernetes-Clusters, -Knotens oder -Pods, die `k8s.cluster.name`, `k8s.node.name` oder `k8s.pod.name` trägt: Sie steht unter **Kubernetes**;
- die eigene eines Containers, die `container.id` trägt, und die einer Anwendung, die `telemetry.sdk.name` trägt: Sie steht unter dem Dienst der Anwendung.

Frühere Versionen haben einige dieser Rechner als Hosts hinzugefügt: Docker- und Podman-Hosts, Kubernetes-Knoten und -Pods sowie einen Host für jeden Pod einer App, die direkt an OneUptime exportiert, mit jedem Rollout einen mehr. Das Upgrade hat sie archiviert, jeden mit einem Eintrag in seinem Feed, der den Grund nennt. Es hat jeden Host behalten, den Sie selbst hinzugefügt haben, jeden Host, dessen Collector OneUptime verwaltet, und jeden Host, der die eigenen Werte eines Hosts gesendet hat. Die archivierten finden Sie unter **Erweitert → Archiviert** in der Liste **Hosts**, wo **Aus dem Archiv holen** einen davon zurückbringt.

## Sehen, welche Hosts Aufmerksamkeit erfordern

Die Liste **Hosts** beginnt mit **Erfordert Aufmerksamkeit**: jeder Host, der defekt ist oder geprüft werden sollte, das Dringendste zuerst, jeder mit dem Grund und einem Schritt zu seiner Seite. Ein Host, der nicht mehr meldet, sagt, wann er zuletzt gemeldet hat. Erfordert nichts Aufmerksamkeit, gibt es keine Karte.

Darunter sagt der **Status** jedes Hosts in einem Wort, wie es ihm geht, mit dem Grund darunter, und **CPU**, **Arbeitsspeicher** und **Datenträger** zeigen, was er zuletzt gemeldet hat:

| Status | Wann |
| --- | --- |
| **Fehlerfrei** | Er meldet, und nichts an ihm muss geprüft werden. |
| **Beeinträchtigt** | Etwas sollte geprüft werden: ein Dateisystem oder seine Inodes zu mehr als 85 % voll, Arbeitsspeicher zu mehr als 90 % belegt, Swap zu mehr als 80 % belegt, ein 15-Minuten-Lastdurchschnitt über dem Doppelten seiner Kerne, eine fehlgeschlagene Systemd-Unit oder eine Collector-Konfiguration, die nicht gestartet ist. |
| **Fehlerhaft** | Etwas ist kritisch: ein Dateisystem oder seine Inodes zu mehr als 95 % voll oder Arbeitsspeicher zu mehr als 95 % belegt. |
| **Meldet nicht** | Seit 15 Minuten ist nichts von ihm eingetroffen, oder zwei Messungen hintereinander fehlen, wenn eine Sonde ihn seltener als alle 5 Minuten liest. Seine letzten Werte stimmen nicht mehr, daher zeigt seine Zeile keine Zahlen und sagt, wann er zuletzt gemeldet hat. |
| **Wird gestartet** | Sein Collector hat sich in den letzten zehn Minuten registriert, und seine ersten Metriken sind unterwegs. Ein Host, der danach nichts gesendet hat, zeigt **Noch keine Daten**. |
| **Meldet** | Er meldet, sendet aber keinen der Werte, die diese Regeln beurteilen, etwa ein Host, dessen Collector ohne `hostmetrics` konfiguriert wurde. |

Die Werte sind die letzte Meldung des Hosts, die OneUptime etwa einmal pro Minute am Host speichert; die Liste braucht daher keinen Zeitraum. Ein Balken wird gelb, wo ein Host geprüft werden sollte, und rot, wo er kritisch ist. **CPU** ist die Belegtzeit über alle Kerne und wird über 90 % gelb, nie rot: Eine ausgelastete CPU ist ein Host bei der Arbeit, und der Lastdurchschnitt zeigt, wann sich Arbeit staut. **Datenträger** ist das vollste Dateisystem, mit seinem Einhängepunkt darunter, so wie `df` seinen Wert `Use%` ausgibt: Für root reservierter Platz zählt nicht mit.

Die **Übersicht** eines Hosts sagt dasselbe: seine Integrität neben dem Zustand seines Collectors, wie lange er schon läuft, und **Erfordert Aufmerksamkeit** für seine eigenen Dateisysteme, seinen Arbeitsspeicher, Swap und seine Last, seinen Collector und jede fehlgeschlagene Systemd-Unit, die die Seite dieser Unit öffnet. **Host-Warnungen** listet die [Warnungen, die OneUptime empfiehlt](/docs/monitor/host-monitor#fertige-warnungsvorlagen), für einen Host und welche davon diesen überwachen, und ihre Schaltfläche öffnet **Empfehlungen** mit den übrigen ausgewählt.

Wie lange ein Host schon läuft, stammt aus `system.uptime`, das der Scraper `system` der Standardkonfiguration von OneUptime sendet. Eine eigene Konfiguration braucht diesen Scraper ebenfalls: siehe [Host-OpenTelemetry-Collector](/docs/telemetry/host-otel-collector).

## Hosts beschriften

Ergänzen Sie den Befehl um Beschriftungen, dann hat der Host sie ab dem Moment, in dem er sich verbindet:

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY --label env=production --label team=payments
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY --label env=production --label team=payments
```
@tab Windows
```powershell
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12; & ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Url 'https://oneuptime.com' -Key 'YOUR_INGESTION_KEY' -Label 'env=production','team=payments'
```
:::

Aus `env=production` wird die Beschriftung `env:production`. Beschriftungen werden hinzugefügt, nie entfernt: Führen Sie den Befehl mit einer weiteren Beschriftung erneut aus, und der Host hat beide. Sie können Hosts auch in der Liste **Hosts** oder mit **Beschriftungsregeln** beschriften. Eine Collector-Konfiguration, die Beschriftungen nennt, gilt nur für Hosts mit einer davon, sodass derselbe Befehl mit anderen Beschriftungen jeder Gruppe von Hosts ihre eigene Konfiguration gibt.

## Ändern, was Hosts erfassen

:::steps
### Eine Collector-Konfiguration erstellen

Öffnen Sie **Produkte → Infrastruktur → Hosts → Konfiguration → Collector-Konfigurationen** und wählen Sie **Collector-Konfiguration erstellen**. Geben Sie ihr einen Namen, das System der Hosts, für die sie gilt, und, um nur einige davon zu erreichen, deren Beschriftungen. Ihre Konfiguration beginnt als OneUptime-Standard für dieses System.

### Ihre config.yaml bearbeiten

Wählen Sie auf der Seite der Konfiguration **Konfiguration bearbeiten**, ändern Sie das YAML und speichern Sie. OneUptime prüft es zuerst und lehnt eine Konfiguration, die es nicht senden kann, mit Begründung ab: siehe [Was eine Konfiguration darf](#was-eine-konfiguration-darf). Behalten Sie in einer Linux-Konfiguration die `operators` des Receivers `journald`: Sie legen jede Journal-Zeile unter ihrer systemd-Unit ab, und die Seite einer fehlgeschlagenen Unit sagt daraus, warum sie fehlschlug. Eine Konfiguration ohne sie kann sie aus **Konfiguration anzeigen** des Linux-Standards übernehmen.

### Zusehen, wie sie die Hosts erreicht

Jede gespeicherte Änderung ist eine neue Version, und die Hosts, für die sie gilt, erhalten sie innerhalb von zwei Minuten. Der Tab **Hosts** der Konfiguration zeigt jeden Host, den Zustand seines Collectors und die Version, die er ausführt.
:::

Ein Host führt die erste Konfiguration der Liste aus, die für ihn gilt: Ziehen Sie die Zeilen unter **Collector-Konfigurationen**, um die Reihenfolge zu ändern. Setzen Sie die engsten Konfigurationen nach oben, etwa eine für Webserver mit `env:production`, und breite, etwa eine für jeden Linux-Host, darunter. Jede Zeile zeigt, wie viele Hosts die Konfiguration ausführen und auf wie vielen sie fehlgeschlagen ist. Die Karte **OneUptime-Standards** unter der Liste zeigt, was ein Host ausführt, wenn keine Konfiguration gilt, und wie viele Hosts das tun. Um das für ein System zu ändern, wählen Sie bei seinem Standard **Konfiguration anzeigen** und dann **Konfiguration daraus erstellen**.

Der OneUptime-Standard für Windows liest aus dem Ereignisprotokoll Security nur die Ereignisse, die OneUptimes [Sicherheitsereignisse](/docs/telemetry/security-events) lesen: An- und Abmeldungen, gestartete Prozesse, Änderungen an Konten, Gruppen, Diensten, geplanten Aufgaben und der Überwachungsrichtlinie sowie das Löschen des Protokolls. Von einem Domänencontroller kommen Änderungen an Gruppenrichtlinien, Vertrauensstellungen und der Kennwortrichtlinie hinzu, Kopien der Kennworthashes der Domäne sowie Kerberos-Tickets in RC4, die sich knacken lassen. Netzwerk- und Dienstanmeldungen und alle übrigen Kerberos-Tickets, der Großteil des Protokolls eines Domänencontrollers oder Dateiservers, bleiben auf dem Host. Um das ganze Protokoll zu senden, erstellen Sie eine Konfiguration aus dem Windows-Standard und setzen in deren Receiver `windows_event_log/security` den Eintrag `channel: Security` an die Stelle der `query` und der `operators`: Der Receiver nimmt einen Kanal oder eine Abfrage, nicht beides.

Von einem Domänencontroller sendet der OneUptime-Standard für Windows auch die Fehler und Warnungen der Ereignisprotokolle Directory Service, DFS Replication und DNS Server, jeweils mit ihrem Protokoll und ihrer Ereignis-ID in den Attributen `winlog.channel` und `winlog.event_id`, und fünf Zahlen des Verzeichnisses: LDAP-Sitzungen, Bindungen und Suchen pro Sekunde, die Dauer der letzten erfolgreichen Bindung und die wartenden Replikationsvorgänge. Andere Windows-Hosts senden, was sie von den drei Protokollen haben, etwa das eines DNS-Servers. Ein Host ohne sie sendet nichts zusätzlich, und das Log seines Collectors nennt beim Start die fehlenden. Ihre eigene Collector-Konfiguration bleibt, wie sie ist: Um sie dort aufzunehmen, kopieren Sie die vier Receiver aus **Konfiguration anzeigen** des Windows-Standards und nennen Sie sie in den Pipelines der Konfiguration. Die Anleitung [Active Directory](/docs/telemetry/active-directory) macht daraus ein Dashboard, Warnungen und Sicherheitsregeln.

### Versionen und Wiederherstellen

Der Tab **Versionen** einer Konfiguration bewahrt jede gespeicherte Änderung auf, die neueste zuerst, mit wer sie gespeichert hat und wann. Wählen Sie **Anzeigen**, um eine Version zu lesen, und **Wiederherstellen**, um sie erneut an die Hosts zu senden: Sie wird als neue Version gespeichert, die sagt, welche sie wiederhergestellt hat, sodass die Liste immer zeigt, was jeder Host erhalten hat.

### Eine Konfiguration für einen Host wählen

Wählen Sie auf der Seite **Collector** eines Hosts **Konfiguration ändern** und wählen Sie eine Konfiguration nur für diesen Host. Angeboten werden Konfigurationen für das System des Hosts und für jedes System. Wählen Sie Automatisch, um den Host wieder der Liste zu überlassen. Ein Host, dessen ausgewählte Konfiguration gelöscht wird, kehrt von selbst zur Liste zurück.

### Wenn eine Konfiguration nicht startet

Der Supervisor prüft eine neue Konfiguration mit dem Collector, bevor er zu ihr wechselt, und kehrt zur letzten funktionierenden Konfiguration zurück, wenn eine nicht startet. Der Host sendet die ganze Zeit weiter. Seine Seite **Collector** zeigt **Konfiguration fehlgeschlagen** mit der Begründung des Collectors, etwa eine Logdatei, die der Collector nicht lesen darf, und OneUptime sendet dem Host diese Konfiguration erst wieder, wenn sie sich ändert. Sobald Sie die Ursache auf dem Host behoben haben, wählen Sie **Erneut versuchen**, um sie noch einmal zu senden.

## Was eine Konfiguration darf

Eine Konfiguration, die OneUptime sendet, läuft auf jedem Host, für den sie gilt. Deshalb prüft OneUptime sie bei jedem Speichern und lehnt eine ab, die gegen eine Regel verstößt:

| Regel | Warum |
| --- | --- |
| Nur die Receiver, Processors, Exporter, Extensions und Connectors auf der Liste von OneUptime | Sie liest den Host und die Dienste darauf. Eine Komponente, die Programme ausführt oder Cloud- oder Cluster-Zugangsdaten liest, steht nicht auf der Liste. |
| Daten verlassen den Host nur über den Exporter `otlp_http`, an `${env:ONEUPTIME_URL}/otlp` mit dem Header `x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}` | Jeder Host sendet an diese OneUptime-Instanz, mit dem Schlüssel, mit dem er installiert wurde. Keine Konfiguration enthält einen Schlüssel. |
| `${env:NAME}` ist das einzige `${...}`, das sie verwenden darf | Ein `${file:...}` oder `${https:...}` würde auf jedem Host gelesen und könnte weitergesendet werden. |
| Keine Einstellung, die ein Programm ausführt oder eine gelesene Datei sendet, etwa `journalctl_path` von journald | Eine Konfiguration darf nicht weiter reichen, als den Host zu lesen. |

Eine Konfiguration kann trotzdem eine sein, die ein Host nicht ausführen kann, etwa ein Receiver für ein anderes System oder eine Logdatei, die dort nicht existiert. Der Collector auf jedem Host prüft das, bevor er wechselt, wie [Wenn eine Konfiguration nicht startet](#wenn-eine-konfiguration-nicht-startet) beschreibt.

## Den Collector eines Hosts prüfen

Öffnen Sie den Host und seine Seite **Collector**. Sie zeigt, wie es um den Collector steht, die Konfiguration, die er ausführt, und **Warum diese Konfiguration**, die Version, die er ausführt, seine **Letzte Meldung** und sein **Collector-Release**. Unter **Auf dem Host** stehen die Befehle, um ihn über eine Shell auf dem Host zu prüfen: ob sein Dienst läuft, sein Log und ein Neustart.

:::tabs
@tab Linux
```bash
sudo systemctl status oneuptime-collector
sudo journalctl -u oneuptime-collector -n 50
sudo systemctl restart oneuptime-collector
```
@tab macOS
```bash
sudo launchctl print system/com.oneuptime.collector
sudo tail -n 50 /usr/local/oneuptime-collector/log/collector.log
sudo launchctl kickstart -k system/com.oneuptime.collector
```
@tab Windows
```powershell
Get-Service oneuptime-collector
Get-WinEvent -FilterHashtable @{ LogName = 'Application'; ProviderName = 'oneuptime-collector' } -MaxEvents 50 | Format-List TimeCreated, Message
Restart-Service oneuptime-collector
```
:::

Unter Linux läuft der Collector als nicht privilegierter Benutzer `oneuptime-collector`, in den Gruppen `systemd-journal` und `adm`, damit er das Journal und die Logs in `/var/log` lesen kann. Unter macOS läuft er als root, wie launchd-Daemons, und unter Windows als LocalSystem, damit er jedes Ereignisprotokoll und jeden Windows-Dienst lesen kann.

## Von Hand eingerichtete Hosts

Ein Host, dessen Collector Sie selbst installiert haben, mit der Anleitung [Host-OpenTelemetry-Collector](/docs/telemetry/host-otel-collector), meldet weiter wie bisher, und OneUptime sendet ihm keine Konfiguration. Um ihn zu übergeben, öffnen Sie die Seite **Collector** des Hosts: Ihr Befehl fügt `--replace-existing` hinzu, das den von Hand installierten Collector (den Dienst `otelcol-contrib`) stoppt und deaktiviert, damit der Host nicht doppelt meldet. Der Host behält seinen Namen, seinen Verlauf und seine Beschriftungen.

## Installationsoptionen

Führen Sie den Befehl erneut aus, um eine davon zu ändern oder auf ein neueres Release zu wechseln: Er ersetzt, was er installiert hat, und lässt den Host in OneUptime, wie er ist.

| Linux und macOS | Windows | Was sie bewirkt |
| --- | --- | --- |
| `--url URL` | `-Url URL` | Wo OneUptime ist. |
| `--key KEY` | `-Key KEY` | Ein Telemetrie-Ingestion-Schlüssel Ihres Projekts. |
| `--host-name NAME` | `-HostName NAME` | Welcher Host in OneUptime die Maschine ist, angegeben mit dessen **Hostname (host.name)**, egal wie sich die Maschine selbst nennt. Der Befehl auf der eigenen Seite **Collector** eines Hosts enthält die Option. |
| `--label KEY=VALUE` | `-Label KEY=VALUE` | Beschriftet den Host. Wiederholen Sie sie für weitere Beschriftungen; unter Windows listen Sie sie mit Kommas auf. |
| `--env NAME=VALUE` | `-EnvVar NAME=VALUE` | Gibt dem Collector eine Umgebungsvariable, für Konfigurationen, die `${env:NAME}` lesen. |
| `--version VERSION` | `-Version VERSION` | Das zu installierende Collector-Release, standardmäßig 0.167.0. |
| `--download-url URL` | `-DownloadUrl URL` | Lädt die Releases von einem Spiegel mit derselben Ordnerstruktur wie bei GitHub. |
| `--proxy URL` | `-Proxy URL` | Leitet die Downloads und den gesamten Verkehr des Collectors über einen HTTP-Proxy. |
| `--memory-limit MIB` | `-MemoryLimit MIB` | Wie viel Arbeitsspeicher der Collector höchstens belegen darf, in MiB: standardmäßig 1024, mindestens 512, oder 0 für keine Grenze. Unter Linux wird der Collector neu gestartet, wenn er mehr belegt. |
| `--replace-existing` | `-ReplaceExisting` | Stoppt und deaktiviert einen von Hand installierten Collector. |
| `--uninstall` | `-Uninstall` | Entfernt den Collector und alles, was der Befehl installiert hat. |

## Deinstallieren

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --uninstall
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --uninstall
```
@tab Windows
```powershell
& ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Uninstall
```
:::

Der Host bleibt mit seinem Verlauf in OneUptime: Archivieren oder löschen Sie ihn in der Liste **Hosts**.

## Fehlerbehebung

:::details Der Befehl meldet, dass OneUptime den Schlüssel abgelehnt hat
HTTP `401`: Der Schlüssel ist falsch, abgelaufen oder wurde gelöscht. HTTP `422`: Er ist deaktiviert, ein Browser-Schlüssel oder an einen Dienst gebunden. Wählen Sie in **Host hinzufügen** einen aktivierten Server-Schlüssel und führen Sie den Befehl erneut aus: Er ersetzt den Schlüssel auf dem Host.
:::

:::details Der Befehl meldet, dass OneUptime nicht gefunden wurde
HTTP `404`: Die Adresse, unter der der Collector nach seiner Konfiguration fragt, Ihre OneUptime-URL gefolgt von `/telemetry/opamp/v1`, erreicht OneUptime nicht. Prüfen Sie, ob `--url` (`-Url` unter Windows) die Adresse ist, unter der Sie OneUptime öffnen, ohne etwas dahinter. Steht ein eigener Proxy oder Load Balancer vor OneUptime, lassen Sie ihn `/telemetry/opamp/v1` an OneUptime weiterleiten, so wie er `/otlp` weiterleitet. Der Collector fragt weiter alle 30 Sekunden nach, sodass sich der Host verbindet, sobald die Adresse funktioniert.
:::

:::details Der Host erscheint nicht
Prüfen Sie, ob der Host Ihre OneUptime-URL über HTTPS erreicht, und lesen Sie dann das Log des Collectors mit dem Befehl für sein System unter [Den Collector eines Hosts prüfen](#den-collector-eines-hosts-prüfen).
:::

:::details Der Host verbindet sich, aber es kommen keine Daten an
Der Collector verbindet sich unter Ihrer OneUptime-URL gefolgt von `/telemetry/opamp/v1`, sendet seine Daten aber an Ihre OneUptime-URL gefolgt von `/otlp`. Steht ein Proxy, eine Firewall oder ein Load Balancer zwischen dem Host und OneUptime, muss dort auch `/otlp` durchgelassen werden. Das Log des Collectors zeigt, was er nicht senden konnte: siehe [Den Collector eines Hosts prüfen](#den-collector-eines-hosts-prüfen).
:::

:::details Der Host meldet, dass seine Konfiguration fehlgeschlagen ist
Seine Seite **Collector** zeigt, warum die Konfiguration nicht gestartet ist. Der Host führt weiter die letzte funktionierende Konfiguration aus und erhält die fehlgeschlagene erneut, wenn sich die Konfiguration ändert oder Sie **Erneut versuchen** wählen.
:::

:::details Der Host zeigt „Meldet nicht“
OneUptime hat seit mehr als 15 Minuten nichts vom Supervisor des Hosts gehört. Prüfen Sie, ob der Dienst `oneuptime-collector` läuft und ob der Host OneUptime noch erreicht.
:::

:::details CPU, Arbeitsspeicher oder Datenträger eines Hosts zeigen einen Strich
OneUptime zeigt lieber keine Zahl als eine alte: Der Host gilt als **Meldet nicht**, oder sein Collector sendet kein `hostmetrics`. Ein Collector, den Sie selbst konfiguriert haben, braucht den Receiver `hostmetrics` mit seinen Scrapern `cpu`, `memory` und `filesystem`, wie in [Host-OpenTelemetry-Collector](/docs/telemetry/host-otel-collector).
:::

## Nächste Schritte

:::cards
- [Hosts ohne Agent](/docs/telemetry/hosts-agentless): Linux-, Windows-, SNMP- oder Bare-Metal-BMC-Hosts über eine Sonde überwachen, ohne einen Agent zu installieren.
- [Host-OpenTelemetry-Collector](/docs/telemetry/host-otel-collector): Den Collector stattdessen selbst installieren und seine Konfiguration schreiben.
- [Host-Monitor](/docs/monitor/host-monitor): Bei dem alarmieren, was Ihre Hosts melden.
- [Ingestion-Schlüssel](/docs/telemetry/ingestion-keys): Die Schlüssel erstellen, eingrenzen und rotieren, mit denen Hosts senden.
- [Kubernetes Agent](/docs/telemetry/kubernetes-agent): Die Knoten und Workloads eines Clusters überwachen.
- [Android-Agent](/docs/telemetry/android-agent): Android-Kiosks, POS-Terminals und Handhelds über Ihren Geräte-Manager überwachen.
:::
