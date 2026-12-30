# VMware-Agent

Der OneUptime-VMware-Agent überwacht VMware vSphere: vCenter Server, ESXi-Hosts, virtuelle Maschinen, Datastores, Cluster, Ressourcenpools und vSAN. Er ist ein unveränderter OpenTelemetry Collector, dessen [Receiver `vcenter`](https://github.com/open-telemetry/opentelemetry-collector-contrib/tree/main/receiver/vcenterreceiver) die vSphere-API mit einem schreibgeschützten Benutzer liest, jede Metrik mit dem Namen Ihres vCenter versieht und sie an OneUptime sendet: kein Plugin auf dem vCenter und nichts innerhalb der VMs. [VMware-Monitore](/docs/monitor/vmware-monitor) alarmieren anhand dessen, was ankommt.

:::cards
- [Agent installieren](#agent-installieren): Ein schreibgeschützter Benutzer, dann das Installationsskript, Docker Compose oder systemd.
- [Was der Agent erfasst](#was-der-agent-erfasst): Jedes vSphere-Objekt, seine Identität und seine Metriken.
- [KI-Agent](#ki-agent): OneUptime AI das vCenter lesen lassen, während sie untersucht.
- [Fehlerbehebung](#fehlerbehebung): Ein Diagnoseskript und die üblichen Probleme.
:::

## So funktioniert es

Ein Agent überwacht einen vSphere-Endpunkt: einen **vCenter Server**, der jedes Rechenzentrum, jeden Cluster und jeden Host abdeckt, den er verwaltet, oder einen **eigenständigen ESXi-Host**, den kein vCenter verwaltet. Führen Sie einen Agent pro vCenter aus. Der Collector durchläuft das gesamte Inventar einmal pro Erfassung (standardmäßig alle 2 Minuten) und sendet eine Ressource pro Objekt. Dieselbe Compose-Datei führt daneben den VMware-KI-Agent für OneUptime AI aus. Lieber ohne Docker? Derselbe Collector läuft mit derselben Konfiguration auch als systemd-Dienst auf jedem Linux-Rechner.

```mermaid title="Von vSphere zu OneUptime"
flowchart TB
    vsphere["vCenter Server<br/>oder ein ESXi-Host"]
    collector["Collector,<br/>Receiver vcenter"] -->|"liest das Inventar<br/>alle 2 Minuten"| vsphere
    collector -->|"OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"untersucht einen<br/>Vorfall oder Alarm"| ai["VMware-KI-Agent"]
    ai -->|"lesende<br/>govc-Befehle"| vsphere
```

Das vCenter registriert sich mit seinen ersten Daten unter dem Namen, den der Agent als `vmware.vcenter.name` an jede Metrik hängt. Um ein vCenter ganz ohne Agent zu überwachen, siehe [VMware ohne Agent](/docs/telemetry/vmware-agentless): Eine Ihrer Sonden erfasst dieselben Daten mit einem schreibgeschützten Konto.

## Bevor Sie beginnen

- Docker Engine 20.10 oder neuer mit dem Plugin Docker Compose v2 oder, für eine Installation ohne Docker, ein Linux-Rechner (x86_64 oder arm64) mit systemd 235 oder neuer. In beiden Fällen muss der Rechner das vCenter per HTTPS (TCP 443) erreichen.
- vCenter Server oder ESXi 7.0 oder neuer: Der Receiver unterstützt vSphere 7 und 8.
- Ein Konto, das einen vSphere-Benutzer anlegen und ihm eine Rolle auf dem obersten vCenter-Objekt zuweisen kann.
- Ein Ingestion-Schlüssel. Legen Sie ihn unter **Projekteinstellungen → Telemetrie & APM → Ingestion-Schlüssel** an und kopieren Sie seinen Wert.

### Wo der Agent laufen sollte

Der Agent spricht per HTTPS mit dem vCenter; er muss also nicht in dessen Nähe laufen und sollte idealerweise weder auf der vCenter Server Appliance noch in einer VM auf dem Cluster laufen, den er überwacht: Fällt dieser Cluster aus, fällt Ihr Monitoring mit ihm aus. Eine kleine Management-VM auf separater Hardware, ein Monitoring-Host oder jeder Rechner, auf dem Docker läuft (oder, ohne Docker, jeder Linux-Rechner mit systemd) und der das vCenter auf TCP 443 erreicht, ist der richtige Ort. Der optionale Syslog-Listener setzt außerdem voraus, dass die ESXi-Hosts den Agent auf dem Syslog-Port erreichen (siehe [ESXi-Syslog senden](#optional-esxi-syslog-senden)).

## Agent installieren

:::steps
### Den schreibgeschützten vSphere-Benutzer anlegen

Der Agent liest immer nur: das Inventar, Leistungszähler und vSAN-Statistiken. Geben Sie ihm ein eigenes Konto mit der eingebauten Rolle **Read-Only**, niemals einen Administrator.

:::tabs
@tab vSphere Client
1. Legen Sie das Konto an: Öffnen Sie _Menu → Administration → Single Sign On → Users and Groups_, wählen Sie die Domain `vsphere.local` (oder Ihre Identitätsquelle), klicken Sie auf **Add**, nennen Sie den Benutzer `oneuptime` und setzen Sie ein Passwort. Der Benutzer ist dann `oneuptime@vsphere.local`.
2. Weisen Sie die Rolle zu: Wählen Sie im Inventar _Hosts and Clusters_ das oberste Objekt **vCenter Server**, öffnen Sie den Tab **Permissions**, klicken Sie auf **Add**, wählen Sie den Benutzer, setzen Sie die Rolle auf **Read-Only** und aktivieren Sie **Propagate to children**.
@tab govc
Von einem Rechner mit Administrator-Zugangsdaten:

```bash
govc sso.user.create -p 'a-strong-password' -R ReadOnly oneuptime
govc permissions.set -principal oneuptime@vsphere.local -role ReadOnly -propagate=true /
```
@tab PowerCLI
Aus einer Sitzung, die als Administrator mit dem vCenter verbunden ist:

```powershell
New-SsoPersonUser -UserName oneuptime -Password 'a-strong-password'
New-VIPermission -Entity (Get-Folder -NoRecursion) -Principal 'VSPHERE.LOCAL\oneuptime' -Role ReadOnly -Propagate:$true
```
@tab ESXi Host Client
Für einen eigenständigen ESXi-Host (ohne vCenter) legen Sie den Benutzer unter _Host → Manage → Security & Users → Users_ an und geben ihm die Rolle Read-Only unter _Host → Manage → Security & Users → Permissions_. Oder führen Sie in der Shell des Hosts `esxcli system account add` aus, dann `esxcli system permission set --id oneuptime --role ReadOnly`.
:::

> [!IMPORTANT]
> Die Weitergabe ist der Teil, den man übersieht. Der Receiver durchläuft Rechenzentren, Cluster, Hosts, VMs, Datastores und Ressourcenpools, und jedes Objekt, das der Benutzer nicht sehen kann, wird stillschweigend ausgelassen. Eine Rolle Read-Only, die auf dem vCenter-Objekt _ohne_ Weitergabe zugewiesen ist, ergibt ein Inventar ohne Inhalt und ein Dashboard voller Nullen.

### Den Agent installieren und starten

Jede OneUptime-Instanz stellt das Installationsskript und die Dateien des Agents für ihr eigenes Release bereit: Die Befehle unten laden sie von `https://oneuptime.com` herunter; ersetzen Sie diese Adresse bei einer selbst gehosteten Instanz durch Ihre URL. Das Installationsskript wird zuerst als `install.sh` gespeichert, sodass Sie es lesen können, bevor Sie es ausführen.

:::tabs
@tab install.sh
Laden Sie das Installationsskript herunter und führen Sie es auf dem Rechner aus, auf dem der Agent laufen soll:

```bash
curl -fsSL https://oneuptime.com/install/vmware-agent -o install.sh
bash install.sh
```

Das Skript fragt nach Ihrer OneUptime-URL, dem Ingestion-Schlüssel, einem Namen für das vCenter, dem vCenter-Endpunkt und den schreibgeschützten Zugangsdaten (das Passwort liest es ohne Echo) sowie danach, ob der KI-Agent Korrekturen anwenden darf (und wenn ja, nach einem eigenen vSphere-Benutzer für ihn und den VMs, die er nie ändern darf). Es installiert nach `/opt/oneuptime-vmware-agent`, schreibt eine mit `0600` geschützte `.env`-Datei und startet den Agent mit Docker Compose. Es setzt jeden Wert so für Docker Compose in Anführungszeichen, wie Sie ihn eingegeben haben, sodass ein Passwort mit `$`, `#`, Leerzeichen oder Anführungszeichen so funktioniert, wie Sie es eingegeben haben. Ein erneuter Lauf des Skripts verwendet alles in einer vorhandenen `.env` wieder, statt erneut zu fragen; so [aktualisieren Sie den Agent](#agent-aktualisieren).
@tab Docker Compose
Laden Sie `docker-compose.yml` und `otel-collector-config.yaml` von Ihrem OneUptime in einen neuen Ordner herunter:

```bash
mkdir oneuptime-vmware-agent && cd oneuptime-vmware-agent
curl -fsSLO https://oneuptime.com/install/vmware-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
```

Legen Sie daneben eine Datei `.env` an. Sie enthält ein Passwort; schützen Sie sie daher mit `chmod 600 .env`:

```bash title=".env"
ONEUPTIME_URL=YOUR_ONEUPTIME_URL
ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
VMWARE_VCENTER_NAME=my-vcenter
VCENTER_ENDPOINT=https://vcsa.example.com
VCENTER_USERNAME=oneuptime@vsphere.local
VCENTER_PASSWORD=a-strong-password
VCENTER_INSECURE_SKIP_VERIFY=true
VCENTER_COLLECTION_INTERVAL=2m
VMWARE_AGENT_CONTAINER_NAME=oneuptime-vmware-agent
VMWARE_AI_AGENT_CONTAINER_NAME=oneuptime-vmware-ai-agent
```

Ein Passwort mit `$`, `#`, Leerzeichen oder Anführungszeichen gehört in einfache Anführungszeichen (siehe [vCenter lehnt die Anmeldung ab](#fehlerbehebung)). Starten Sie den Agent:

```bash
docker compose up -d
```
@tab systemd
Der Agent braucht kein Docker: Er besteht aus einem OpenTelemetry-Collector-Binary und einer Konfigurationsdatei. Auf einem Linux-Rechner (x86_64 oder arm64) mit systemd 235 oder neuer (Ubuntu 18.04, Debian 10, RHEL 8 oder neuer) führen Sie das Release von `otelcol-contrib`, das der Agent festlegt, mit derselben `otel-collector-config.yaml` als systemd-Dienst aus. Die Unit, die der Agent dafür mitbringt, [`oneuptime-vmware-agent-native.service`](https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent-native.service), führt den Collector als kurzlebigen, unprivilegierten Benutzer ohne Capabilities aus, der nirgends schreiben kann.

Laden Sie den Collector, die Konfiguration und die Unit herunter und installieren Sie sie nach `/opt/oneuptime-vmware-agent`:

```bash
cd "$(mktemp -d)"
VERSION=0.167.0   # the collector release the agent pins
ARCH=$(uname -m | sed 's/x86_64/amd64/;s/aarch64/arm64/')
curl -fL -o otelcol-contrib.tar.gz \
  https://github.com/open-telemetry/opentelemetry-collector-releases/releases/download/v${VERSION}/otelcol-contrib_${VERSION}_linux_${ARCH}.tar.gz
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
curl -fsSL -o oneuptime-vmware-agent.service \
  https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent-native.service

sudo install -d -m 0755 /opt/oneuptime-vmware-agent
sudo tar --no-same-owner --preserve-permissions -xzf otelcol-contrib.tar.gz -C /opt/oneuptime-vmware-agent otelcol-contrib
sudo install -m 0644 otel-collector-config.yaml /opt/oneuptime-vmware-agent/otel-collector-config.yaml
sudo install -m 0644 oneuptime-vmware-agent.service /etc/systemd/system/oneuptime-vmware-agent.service
```

Die Einstellungen kommen in `/opt/oneuptime-vmware-agent/.env`: dieselben Variablen wie in der `.env` der Docker-Installation. Sie enthält ein Passwort; machen Sie sie daher nur für root lesbar, bevor Sie sie öffnen:

```bash
sudo touch /opt/oneuptime-vmware-agent/.env
sudo chmod 600 /opt/oneuptime-vmware-agent/.env
sudoedit /opt/oneuptime-vmware-agent/.env
```

Tragen Sie Folgendes ein:

```bash
ONEUPTIME_URL=YOUR_ONEUPTIME_URL
ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
VMWARE_VCENTER_NAME=my-vcenter
VCENTER_ENDPOINT=https://vcsa.example.com
VCENTER_USERNAME="oneuptime@vsphere.local"
VCENTER_PASSWORD="a-strong-password"
VCENTER_INSECURE_SKIP_VERIFY=true
VCENTER_COLLECTION_INTERVAL=2m
```

systemd liest diese Datei, keine Shell: Setzen Sie Benutzername und Passwort in doppelte Anführungszeichen, wobei jedes `\` als `\\` und jedes `"` als `\"` geschrieben wird — `DOMAIN\user` ist `"DOMAIN\\user"` —, während `$`, `#`, `'` und Leerzeichen unverändert hineinkommen. Das ist die Form, die jede systemd-Version gleich liest; ältere Versionen (etwa die von RHEL 8) verwerfen einen Backslash sogar in einfachen Anführungszeichen. Starten Sie dann den Agent und lassen Sie ihn bei jedem Booten starten:

```bash
sudo systemctl daemon-reload
sudo systemctl enable oneuptime-vmware-agent
sudo systemctl restart oneuptime-vmware-agent
```

Diese Installation führt nur den Collector aus: Der [KI-Agent](#ki-agent) wird nur als Container-Image ausgeliefert. Führen Sie einen Agent pro vCenter aus: Wenn Sie von der Docker-Installation wechseln, führen Sie dort zuerst `docker compose down` aus, sonst kommt jede Metrik doppelt an.
:::

### Die Installation prüfen

Prüfen Sie, ob der Agent läuft, und lesen Sie die Logs des Collectors:

```bash
docker compose ps
docker logs -f oneuptime-vmware-agent
```

Mit systemd installiert? Prüfen Sie stattdessen den Dienst und sein Journal:

```bash
systemctl status oneuptime-vmware-agent --no-pager
sudo journalctl -u oneuptime-vmware-agent -f
```

Sobald der Collector gestartet ist, sollten seine Logs diese Zeile zeigen:

```text
Everything is ready. Begin running and processing data.
```

### Das vCenter in OneUptime finden

Es wird nichts gesendet, bis der erste vollständige Durchlauf des Inventars abgeschlossen ist; warten Sie also ein Erfassungsintervall ab (standardmäßig 2 Minuten). Öffnen Sie dann **Produkte → Infrastruktur → VMware → Alle vCenter**: Das vCenter ist da, mit seinen Rechenzentren, Clustern, ESXi-Hosts, virtuellen Maschinen, Datastores und Ressourcenpools. Seine Seite **Topologie** zeichnet alles als eine Karte und markiert, was Aufmerksamkeit erfordert: siehe [Topologie](/docs/telemetry/topology#die-eigene-karte-einer-ressource-öffnen). Im **Inventar** ist jede VM, jeder ESXi-Host, jeder Cluster und jeder Datastore ein Element mit dem Namen, den vCenter ihm gibt, und unter dem Namen steht, wo es sich befindet: bei einer VM ihr Host und ihr Cluster, bei einem Host sein Cluster und sein Rechenzentrum.
:::

## Umgebungsvariablen

Docker Compose liest diese aus der `.env` neben `docker-compose.yml`; die systemd-Installation liest sie aus `/opt/oneuptime-vmware-agent/.env`, und ihre Unit setzt dieselben Standardwerte.

| Variable | Erforderlich | Beschreibung |
| --- | --- | --- |
| `ONEUPTIME_URL` | Ja | Ihre OneUptime-URL, etwa `https://oneuptime.com` oder Ihre selbst gehostete Instanz. Verwenden Sie `http://` und ihren Port, wenn die Instanz nur HTTP spricht. |
| `ONEUPTIME_INGESTION_KEY` | Ja | Der Ingestion-Schlüssel aus **Projekteinstellungen → Telemetrie & APM → Ingestion-Schlüssel**. |
| `VMWARE_VCENTER_NAME` | Nein | Der Name des vCenter in OneUptime, an jede Metrik als Ressourcenattribut `vmware.vcenter.name` gehängt. Halten Sie ihn stabil: Eine spätere Änderung registriert ein zweites vCenter. Standard ist `vmware-vcenter`. |
| `VCENTER_ENDPOINT` | Ja | Schema und Host des vCenter Server oder eines eigenständigen ESXi-Hosts, **ohne** `/sdk`, etwa `https://vcsa.example.com`. |
| `VCENTER_USERNAME` | Ja | Der vSphere-Benutzer mit der Rolle Read-Only, etwa `oneuptime@vsphere.local` (oder `DOMAIN\user` für eine Active-Directory-Identitätsquelle). |
| `VCENTER_PASSWORD` | Ja | Das Passwort dieses Benutzers. Enthält es `$`, `#`, Leerzeichen oder Anführungszeichen, setzen Sie es in der `.env` der Docker-Installation in einfache Anführungszeichen (`install.sh` erledigt das für Sie) und in der der systemd-Installation in doppelte (siehe [Fehlerbehebung](#fehlerbehebung)). |
| `VCENTER_INSECURE_SKIP_VERIFY` | Nein | `true` akzeptiert das standardmäßige selbstsignierte (VMCA-)Zertifikat des vCenter; `false` lässt die TLS-Prüfung eingeschaltet. Standard ist `false`. |
| `VCENTER_COLLECTION_INTERVAL` | Nein | Wie oft das gesamte Inventar gelesen wird. Erhöhen Sie es bei sehr großen vCenter auf `5m` oder `10m`. Standard ist `2m`. |
| `VMWARE_AGENT_CONTAINER_NAME` | Nein | Der Containername des Collectors. Standard ist `oneuptime-vmware-agent`. Der Agent eines zweiten vCenter auf demselben Rechner braucht eigene Namen, siehe [Mehrere vCenter überwachen](#mehrere-vcenter-überwachen). Das Installationsskript benennt die Container eines neuen Agents nach seinem Ordner, sofern Sie sie nicht setzen, und behält sie bei, wenn Sie das Skript erneut ausführen. |
| `VMWARE_AI_AGENT_CONTAINER_NAME` | Nein | Der Containername des KI-Agents. Standard ist `oneuptime-vmware-ai-agent`, bei einem zweiten Agent ein Name neben dem seines Collectors, etwa `oneuptime-vmware-ai-agent-vcenter2`. |

Die eigenen Einstellungen des KI-Agents stehen unter [KI-Agent](#ki-agent).

## Was der Agent erfasst

Bei jedem `VCENTER_COLLECTION_INTERVAL` durchläuft der Receiver das gesamte vSphere-Inventar und sendet eine OpenTelemetry-Ressource pro Objekt. Die Identität jedes Objekts steckt in seinen **Ressourcenattributen** — `vcenter.datacenter.name`, `vcenter.cluster.name`, `vcenter.host.name`, `vcenter.vm.name` / `vcenter.vm.id`, `vcenter.datastore.name`, `vcenter.resource_pool.name` / `vcenter.resource_pool.inventory_path` —, und der Agent fügt `vmware.vcenter.name` hinzu, sodass OneUptime alles unter Ihrem vCenter ablegt:

| vSphere-Objekt | Identität (Ressourcenattribute) | Metriken |
| --- | --- | --- |
| Rechenzentrum | `vcenter.datacenter.name` | `vcenter.datacenter.cluster.count`, `vcenter.datacenter.host.count`, `vcenter.datacenter.vm.count`, `vcenter.datacenter.datastore.count`, `vcenter.datacenter.disk.space`, `vcenter.datacenter.cpu.limit`, `vcenter.datacenter.memory.limit` |
| Cluster | + `vcenter.cluster.name` | `vcenter.cluster.cpu.effective`, `vcenter.cluster.cpu.limit`, `vcenter.cluster.memory.effective`, `vcenter.cluster.memory.limit`, `vcenter.cluster.host.count`, `vcenter.cluster.vm.count`, `vcenter.cluster.vm_template.count`, `vcenter.cluster.vsan.*` (Durchsatz, Operationen, Latenz, Überlastungen) |
| ESXi-Host | + `vcenter.host.name` (und `vcenter.cluster.name`, wenn der Host in einem Cluster ist) | `vcenter.host.cpu.usage` / `.capacity` / `.utilization` / `.reserved`, `vcenter.host.memory.usage` / `.utilization` / `.capacity`, `vcenter.host.disk.latency.avg` / `.latency.max` / `.throughput`, `vcenter.host.network.usage` / `.throughput` / `.packet.rate` / `.packet.drop.rate` / `.packet.error.rate`, `vcenter.host.vsan.*`, `vcenter.host.alarm.count` |
| Virtuelle Maschine | + `vcenter.host.name`, `vcenter.vm.name`, `vcenter.vm.id` (Instanz-UUID); `vcenter.resource_pool.*` oder `vcenter.virtual_app.*` | `vcenter.vm.disk.usage`, `vcenter.vm.disk.utilization`, `vcenter.vm.memory.usage` / `.utilization` / `.ballooned` / `.swapped` / `.swapped_ssd`; nur eingeschaltete VMs: `vcenter.vm.cpu.usage`, `vcenter.vm.cpu.readiness`, `vcenter.vm.cpu.utilization`, `vcenter.vm.disk.latency.avg` / `.latency.max` / `.throughput`, `vcenter.vm.network.*`, `vcenter.vm.vsan.*` |
| VM-Vorlage | `vcenter.vm_template.name`, `vcenter.vm_template.id` | nur `vcenter.vm.disk.usage` |
| Datastore | + `vcenter.datastore.name` | `vcenter.datastore.disk.usage`, `vcenter.datastore.disk.utilization`, `vcenter.datastore.alarm.count` |
| Ressourcenpool | + `vcenter.resource_pool.name`, `vcenter.resource_pool.inventory_path` | `vcenter.resource_pool.cpu.usage` / `.cpu.shares`, `vcenter.resource_pool.memory.usage` / `.memory.shares` / `.memory.ballooned` / `.memory.swapped` / `.memory.granted` |

Zähl- und Kapazitätsmetriken fächern sich über **Datenpunktattribute** auf, und genau danach filtern und gruppieren Sie in Monitorkriterien:

| Attribut | Werte | Getragen von |
| --- | --- | --- |
| `direction` | `read` / `write` für Festplatten, `transmitted` / `received` für das Netzwerk | Festplattenlatenz und -durchsatz, Netzwerkdurchsatz und Paketraten |
| `disk_state` | `available` / `used` | `vcenter.datastore.disk.usage`, `vcenter.vm.disk.usage`, `vcenter.datacenter.disk.space` |
| `status` | `red` / `yellow` / `green` / `gray` (der Gesamtstatus des Objekts in vSphere) | `vcenter.datacenter.cluster.count` / `.host.count` / `.vm.count` |
| `vcenter.alarm.state` | `red` / `yellow` | `vcenter.host.alarm.count`, `vcenter.datastore.alarm.count` |
| `power_state` | Hosts: `on` / `off` / `standby` / `unknown`; VMs: `on` / `off` / `suspended` / `unknown` | `vcenter.datacenter.host.count` / `.vm.count`, `vcenter.cluster.vm.count` |
| `effective` | `true` / `false` (als Strings gespeichert) | `vcenter.cluster.host.count` |
| `object` | Die NIC-, Festplatten- oder vCPU-Instanz (etwa `vmnic0`) | Festplatten- und Netzwerkserien pro Gerät von Hosts und VMs |
| `cpu_reservation_type` | `total` / `used` | `vcenter.host.cpu.reserved` |
| `type` | Speicher: `guest` / `host` / `overhead`, `private` / `shared`; vSAN: `read` / `write` / `unmap` | Speicherserien von Ressourcenpools, vSAN-Latenz und -Operationen |

Die Einheiten sind die eigenen OTLP-Einheiten des Receivers, die OneUptime für die Anzeige skaliert: `MHz` für CPU-Nutzung und -Kapazität, `%` für Auslastung und CPU-Readiness, `MiBy` für den Speicher von Hosts, VMs und Ressourcenpools, `By` für den Speicher von Clustern und Rechenzentren und für allen Festplattenplatz, `ms` für die Festplattenlatenz von Hosts und VMs und `us` (Mikrosekunden) für die vSAN-Latenz. In Monitorkriterien erhalten die Identitätsattribute das Präfix `resource.` (`resource.vcenter.host.name`, `resource.vmware.vcenter.name`), während Datenpunktattribute ohne Präfix bleiben (`disk_state`, `power_state`, `status`).

OneUptime schreibt außerdem die Auslagerungsraten, nach denen es jede VM und jeden Ressourcenpool beurteilt, `oneuptime.vmware.vm.memory.swap_out.rate` / `.swap_in.rate` und `oneuptime.vmware.resource_pool.memory.swap_out.rate` / `.swap_in.rate`, aus dem, was der Receiver sendet: siehe [Ausgelagerter Arbeitsspeicher ist keine laufende Auslagerung](#ausgelagerter-arbeitsspeicher-ist-keine-laufende-auslagerung).

`vcenter.host.memory.capacity`, `vcenter.host.alarm.count` und `vcenter.datastore.alarm.count` sind upstream standardmäßig aus; die mitgelieferte Konfiguration schaltet sie ein. Durch die erste teilt OneUptime für die Speicherauslastung der Hosts, und die beiden anderen sagen, welche Hosts und Datastores in vCenter einen Alarm haben: Sie kamen mit Version 0.167.2 des Agenten, und ein älterer sagt OneUptime nur, wie viele Hosts eines Rechenzentrums ein Problem haben. Ein Kommentar in `otel-collector-config.yaml` listet die anderen optionalen Metriken auf (`vcenter.vm.cpu.time`, `vcenter.vm.memory.granted`, `vcenter.host.memory.active`, `vcenter.host.memory.ballooned`, `vcenter.host.memory.granted`, `vcenter.vm.network.broadcast.packet.rate`, `vcenter.vm.network.multicast.packet.rate`): Schalten Sie jede davon auf dieselbe Weise ein.

### Betriebszustand von VMs

Der Receiver sendet keine Metrik für den Betriebszustand einer VM. Er sendet `vcenter.vm.cpu.*` **nur für eingeschaltete VMs**; OneUptime leitet den Zustand daher aus dem ab, was in jeder Erfassung ankam: Eine VM, die CPU-Metriken gemeldet hat, ist **Eingeschaltet**; eine, die nur Speicher- und Festplattennutzung gemeldet hat, ist **Ausgeschaltet** (oder angehalten: vSphere unterscheidet die beiden hier nicht). VM-Vorlagen haben keinen Betriebszustand. Dies liest **eine ganze Erfassung auf einmal**, weshalb das mitgelieferte `sending_queue.batch` des Exporters eine große `min_size` und mit Absicht `max_size: 0` (keine Obergrenze) hat: Eine auf zwei Exporte verteilte Erfassung würde die Inventarzählwerte auf null setzen und VMs „aus“ schalten. Behalten Sie die Batch-Einstellungen bei, wie sie ausgeliefert werden.

## Das vCenter in OneUptime

![Die vCenter-Übersicht mit den Zählwerten für Rechenzentren, Cluster, ESXi-Hosts, virtuelle Maschinen und Datastores sowie Host-CPU, Host-Speicher, Datastore-Nutzung und VM-CPU-Ready](/docs/static/images/VMwareVCenterOverview.png)

Die **Übersicht** beantwortet zuerst die Frage, ob dieses vCenter gesund ist. Ihr Kopfbereich zeigt, ob Daten ankommen und wie es um das vCenter steht: **Fehlerfrei**, **Beeinträchtigt**, solange etwas einen Blick braucht, **Fehlerhaft**, solange etwas sofort jemanden braucht, oder **Integrität unbekannt**, solange das vCenter getrennt ist, denn seine letzte Meldung ist dann nicht mehr die Wahrheit. Ihre Chips zählen die Rechenzentren, die Cluster, die ESXi-Hosts, die vCenter erreicht, von allen, die eingeschalteten VMs von allen, die Vorlagen und die Datastores, und alle außer den Rechenzentren öffnen ihre Liste.

Danach folgt **Erfordert Aufmerksamkeit**: alles, was jemanden braucht, das Dringendste zuerst, jeweils mit dem Grund und einen Schritt von seiner Seite entfernt. Ein ESXi-Host, den vCenter nicht erreicht, ein Datastore, der zu mehr als 90 % voll ist, und eine VM, deren Arbeitsspeicher ihr Host gerade auslagert, sind kritisch. Ein Host, der zu mehr als 90 % ausgelastet ist, ein Datastore, der zu mehr als 80 % voll ist, eine VM, die auf eine freie CPU wartet, deren Arbeitsspeicher der Host zurückholt oder die ausgelagerten Arbeitsspeicher zurückliest oder mehr als 1 GiB davon behält, und ein Cluster mit Hosts, die nicht effektiv sind, oder ohne den Arbeitsspeicher, um einen davon zu verlieren, brauchen einen Blick. Was vCenter selbst zu einem Objekt meldet, steht ebenfalls dort: siehe [Probleme, die vCenter meldet](#probleme-die-vcenter-meldet). Jeden dieser Schwellenwerte kann Ihr Projekt ändern oder ausschalten: siehe [Integritätsregeln](#integritätsregeln). Braucht nichts Aufmerksamkeit, gibt es keine Karte.

Darunter stehen die effektiven Hosts, Host-CPU und -Arbeitsspeicher nach Kapazität gewichtet, der vollste Datastore und die schlechteste CPU-Ready-Zeit einer VM, mit ihren Diagrammen; **ESXi-Hosts**, Status und Last jedes Hosts, einen Schritt von seiner Seite entfernt; und die größten Verbraucher.

### Was der Status eines Hosts sagt

vCenter meldet die CPU- und Arbeitsspeichernutzung eines Hosts nur, solange der Host verbunden ist und läuft, und ein laufender ESXi-Host nutzt immer Arbeitsspeicher. Ein Host, der überhaupt keine Nutzung meldet, ist also nicht in Betrieb, und was sein Rechenzentrum zählt – Hosts, zu denen vCenter den Kontakt verloren hat, ausgeschaltete Hosts und Hosts im Standby –, sagt, auf welche Weise:

| Status | Wann |
| --- | --- |
| **Verbunden** | vCenter erreicht ihn, und er meldet, was er nutzt. Er braucht einen Blick, solange seine CPU oder sein Arbeitsspeicher zu mehr als 90 % ausgelastet ist oder vCenter ein Problem an ihm meldet. |
| **Reagiert nicht** | vCenter hat den Kontakt zu ihm verloren: Er ist abgestürzt, hat Strom oder sein Verwaltungsnetz verloren oder wurde getrennt. Kritisch: Seine VMs zeigen **Getrennt** und sind ausgefallen, sofern vSphere HA sie nicht anderswo neu gestartet hat. |
| **Ausgeschaltet** | Jemand hat ihn über vCenter ausgeschaltet. Für sich allein kein Problem. |
| **Im Standby** | vSphere DPM hat ihn in den Standby versetzt, um Strom zu sparen, und weckt ihn, wenn der Cluster ihn braucht. Für sich allein kein Problem. |
| **Ausgeschaltet oder im Standby** | Er meldet keine Nutzung, und sein Rechenzentrum hat ausgeschaltete Hosts und andere im Standby. |
| **Keine Nutzung gemeldet** | Er meldet keine Nutzung, und was sein Rechenzentrum zählt, sagt nicht, warum. Er braucht einen Blick. |
| **Meldet nicht** | vCenter hat ihn seit mehr als 15 Minuten nicht gemeldet. |

### Probleme, die vCenter meldet

vCenter löst Alarme auf Hosts, VMs, Clustern und Datastores aus und führt Konfigurationsprobleme auf, etwa eingeschaltetes SSH oder einen Cluster, der kein Failover leisten kann. **Erfordert Aufmerksamkeit** nennt das Objekt und das Problem, seine Liste sagt es unter dem Status des Objekts und zeigt die betroffenen zuerst, und die Seite des Objekts führt alle unter **Probleme in vCenter** auf. Wie viel sich sagen lässt, hängt davon ab, was das vCenter erfasst:

| Erfasst von | Was OneUptime sagt |
| --- | --- |
| Einer Sonde, ab Version 19.1.0 | Jedes Problem mit Namen, ob es ein Alarm oder ein Konfigurationsproblem ist, kritisch oder eine Warnung, seit wann, und ob es jemand in vCenter bestätigt hat |
| Dem VMware-Agent, ab Version 0.167.2 | Wie viele kritische Alarme und Warnalarme jeder Host und jeder Datastore hat; bei VMs und Clustern nur, wie viele in einem Rechenzentrum ein kritisches Problem haben |
| Einem älteren Agent oder einer älteren Sonde | Wie viele Hosts, VMs und Cluster in einem Rechenzentrum ein Problem haben |

Wo OneUptime nicht weiß, welche es sind, sagen die Liste und die Seite des Objekts, wie Sie es herausfinden: Aktualisieren Sie den Agent, [lassen Sie eine Sonde das vCenter erfassen](/docs/telemetry/vmware-agentless), oder sehen Sie im vSphere Client unter _Monitor → Issues and Alarms_ nach. Die Rolle Read-Only reicht für all das.

Was OneUptime schon sagt, wird nicht doppelt gesagt: Die Alarme eines Hosts, den vCenter nicht erreicht, die CPU- und Speicheralarme eines ausgelasteten Hosts und der Nutzungsalarm eines vollen Datastores stehen nur unter **Probleme in vCenter**, ebenso die Warnungen einer VM. OneUptime liest Alarme nur: Bestätigen Sie sie in vCenter, oder setzen Sie sie dort zurück.

### Ausgelagerter Arbeitsspeicher ist keine laufende Auslagerung

`vcenter.vm.memory.swapped` ist, wie viel vom Arbeitsspeicher einer VM in der Swap-Datei ihres Hosts liegt. ESXi lässt eine ausgelagerte Seite dort, bis die VM wieder darauf zugreift, daher kann eine VM ein paar MiB noch wochenlang ausgelagert behalten, nachdem der Speicherdruck vorbei ist, der sie dorthin gebracht hat. Arbeitsspeicher, der von früher übrig ist, ist für sich allein kein Problem: Ein Host, der gerade Arbeitsspeicher auslagert, schon.

Wo eine Sonde das vCenter erfasst, liest sie die eigenen Auslagerungsraten von vSphere, `mem.swapoutRate` und `mem.swapinRate`, gemittelt seit der vorherigen Erfassung: Sie berücksichtigen auch Arbeitsspeicher, der zwischen zwei Meldungen ausgelagert und wieder zurückgelesen wurde. Der Receiver `vcenter` des Agents sendet keine Auslagerungsrate, daher leitet OneUptime sie bei einem vCenter, das der Agent erfasst, daraus ab, wie sich der ausgelagerte Arbeitsspeicher einer VM zwischen zwei Meldungen verändert. Die Seite einer VM zeigt unter **Auslagerung jetzt**, in welche Richtung sich ihr Arbeitsspeicher bewegt und woher die Rate stammt: **Von vSphere gemessen** oder **Aus den letzten zwei Meldungen errechnet**. Mit den Standardregeln:

| Ausgelagerter Arbeitsspeicher einer VM | Erfordert Aufmerksamkeit zeigt |
| --- | --- |
| Der Host lagert ihn gerade aus | Kritisch |
| Die VM liest ausgelagerten Arbeitsspeicher schneller als 1 MiB/s zurück | Braucht einen Blick |
| Bleibt gleich, mehr als 1 GiB davon | Braucht einen Blick, als früher ausgelagert |
| Bleibt gleich, 1 GiB oder weniger | Nichts |

Eine errechnete Rate braucht zwei Meldungen, die weniger als 15 Minuten auseinanderliegen, daher sagt die erste Meldung einer VM, oder eine nach einer Lücke, nur, wie viel ausgelagert ist. Ein Ressourcenpool braucht nur einen Blick, solange sein Arbeitsspeicher ausgelagert wird; vSphere hat für einen Pool keine eigene Auslagerungsrate, daher wird seine Rate immer errechnet.

OneUptime schreibt die Rate, nach der es beurteilt, als eigene Metriken, `oneuptime.vmware.vm.memory.swap_out.rate` und `oneuptime.vmware.resource_pool.memory.swap_out.rate` (und ihre `swap_in`-Gegenstücke), ganz gleich, ob eine Sonde oder der Agent das vCenter erfasst. Die [Warnungsvorlagen](/docs/monitor/vmware-monitor#fertige-warnungsvorlagen) **VM Memory Swapping** und **Resource Pool Memory Swapping** lesen sie.

### Integritätsregeln

Jeder Schwellenwert oben ist eine Regel, die Ihr Projekt ändern kann: Öffnen Sie **Produkte → Infrastruktur → VMware**, dann **Einstellungen → Integritätsregeln**. Die Regeln gelten für jedes vCenter des Projekts, sofern es keine [eigenen Regeln](#regeln-für-ein-vcenter-einen-cluster-einen-host-oder-eine-vm) hat: **Erfordert Aufmerksamkeit**, die Seite jedes Objekts, die Spalte Status und die Balken der Listen sowie die Topologie. Die Kacheln der Übersicht, die über Hosts oder VMs mitteln, behalten eigene Schwellenwerte. Lassen Sie einen Schwellenwert leer, um seine Regel auszuschalten. Was keinen Schwellenwert hat, wird immer angezeigt: ein Host, den vCenter nicht erreicht, ein Cluster ohne den Arbeitsspeicher, um einen Host zu verlieren, und die Probleme, die vCenter meldet.

| Karte | Regel | Standard |
| --- | --- | --- |
| **Ausgelastete ESXi-Hosts** | CPU, Arbeitsspeicher | Eine Warnung über jeweils 90 % |
| **Volle Datenspeicher** | Belegter Speicherplatz | Eine Warnung über 80 %, kritisch über 90 % |
| **VM-Auslagerung** | Aktuelles Auslagern | Kritisch über 0 KiB/s: jedes Auslagern |
| **VM-Auslagerung** | Zurücklesen von ausgelagertem Arbeitsspeicher | Eine Warnung über 1024 KiB/s |
| **VM-Auslagerung** | Früher ausgelagert, derzeit keine Auslagerung | Eine Warnung über 1024 MiB |
| **VM-Ballooning und CPU Ready** | Per Ballooning zurückgeholter Arbeitsspeicher, CPU Ready | Eine Warnung über 0 MiB (jedes Ballooning), über 10 % |
| **Auslagerung in Ressourcenpools** | Aktuelles Auslagern | Eine Warnung über 0 KiB/s: jedes Auslagern |

Die Standardwerte sind die Schwellenwerte, bei denen die [Warnungsvorlagen](/docs/monitor/vmware-monitor#fertige-warnungsvorlagen) auslösen: VM Memory Swapping löst aus, solange der Host den Arbeitsspeicher einer VM auslagert, und VM Swapped Memory High bei mehr als 1 GiB, das noch in der Swap-Datei liegt. Eine Regel zu ändern ändert, was die Seiten markieren, nicht Ihre Monitore, die ihre eigenen Kriterien behalten.

**Mindestdauer.** Jede Karte kann warten, bevor sie ein Objekt markiert: Öffnen Sie auf der Karte **Weitere Felder** und setzen Sie **Mindestdauer (Minuten)**. Ein Objekt wird dann erst markiert, wenn jede Meldung über diesen Zeitraum den Schwellenwert überschritten hat, sodass ein Host, der eine Meldung lang ausgelastet ist, nicht wie einer gekennzeichnet wird, der die ganze Zeit ausgelastet ist. Bei 0, dem Standardwert, entscheidet die letzte Meldung; die längste Wartezeit beträgt 30 Minuten. **Erfordert Aufmerksamkeit** zeigt bei einer Regel mit Mindestdauer, wann ihre Bedingung zu gelten begann.

#### Regeln für ein vCenter, einen Cluster, einen Host oder eine VM

Unter **Überschreibungen**, am Ende derselben Seite, gibt **Überschreibung hinzufügen** einem vCenter, einem Cluster, einem ESXi-Host oder einer VM eigene Regeln: etwa einem Labor-vCenter, das nie jemanden alarmieren soll, oder einem Cluster aus Batch-Hosts, der unter hoher Last laufen soll. Wählen Sie, wo sie gelten, dann die Regeln, die sie ändern; jede Regel zeigt, was sie ersetzt. Regeln, die eine Überschreibung nicht enthält, bleiben, wie sie sind.

Regel für Regel hat die spezifischste Überschreibung Vorrang: die einer VM vor der ihres Hosts, die eines Hosts vor der seines Clusters, die eines Clusters vor der seines vCenters und die eines vCenters vor den Regeln des Projekts. Die Regeln eines Clusters beurteilen auch seine Hosts, deren VMs und seine Ressourcenpools, und die Regeln eines Hosts beurteilen seine VMs; ein Datenspeicher folgt den Regeln seines vCenters. Jede Zeile unter **Überschreibungen** zeigt, wofür sie gilt, in welchem vCenter und was sie ändert. Löschen Sie eine, um das Objekt wieder den allgemeineren Regeln zu überlassen.

### ESXi-Hosts

![Die Seite Hosts mit jedem ESXi-Host samt Cluster, Rechenzentrum, CPU- und Speicherauslastung](/docs/static/images/VMwareHosts.png)

Die Liste **Hosts** zeigt den Status jedes Hosts, darunter den Grund, warum er einen Blick braucht, sowie seine CPU und seinen Arbeitsspeicher, über 90 % gelb. Wählen Sie einen Host aus, um seine Seite zu öffnen. Sie beantwortet, was die Seite eines Hosts außerhalb von VMware beantwortet, mit dem, was vCenter über einen Hypervisor weiß:

- **Übersicht**: **Erfordert Aufmerksamkeit** für den Host und die VMs, die er ausführt; CPU, Arbeitsspeicher, die Latenz der langsamsten Festplatte und der Netzwerkdurchsatz im gewählten Zeitraum, als Kacheln und Diagramme (ziehen Sie über ein Diagramm, um hineinzuzoomen); die offenen Vorfälle und Warnungen des Hosts; seine am stärksten ausgelasteten virtuellen Maschinen, wobei die markiert sind, die auf eine physische CPU warten; seine physischen Netzwerkadapter und Speichergeräte, wobei Paketfehler und langsame Festplatten markiert sind; welche Host-Warnungen eingeschaltet sind; und die Details des Hosts.
- **Virtuelle Maschinen**: die VMs und Vorlagen auf dem Host mit Status, Ressourcenpool, CPU Ready, CPU und Arbeitsspeicher.
- **Metriken**: die CPU-, Arbeitsspeicher-, Netzwerk- und Festplattenserien des Hosts als Diagramme, pro Netzwerkadapter und Speichergerät, jedes davon im Metrik-Explorer zu öffnen.
- **Protokolle**: das eigene Syslog des Hosts, sobald er es sendet (siehe [ESXi-Syslog senden](#optional-esxi-syslog-senden)). Bis dahin zeigt der Tab die Befehle, die diesen Host oder seinen ganzen Cluster auf den Agent verweisen. Ein vCenter, das eine Sonde erfasst, hat kein Syslog, da eine Sonde es nicht empfängt.

Meldet vCenter einen Host nicht mehr, sagt die Seite das über ihren Tabs, mit dem Zeitpunkt, zu dem vCenter ihn zuletzt gemeldet hat. Nach 15 Minuten ohne Meldung verlässt der Host das Inventar: Seine Seite sagt das dann und zeigt weiterhin seine früheren Metriken.

Die sechs Host-Warnungen (ein Host, der nicht reagiert, CPU- und Arbeitsspeicher-Sättigung, hohe Festplattenlatenz, Netzwerk-Paketfehler und verworfene Pakete) überwachen jeweils alle Hosts des vCenters und lösen für jeden Host aus, der sie überschreitet. Die Karte **Host-Warnungen** auf der Seite eines Hosts zeigt, welche eingeschaltet sind, und ihre Schaltfläche öffnet die **Empfehlungen** des vCenters mit den fehlenden bereits ausgewählt: Erstellen Sie sie dort einmal, für alle Hosts.

### Virtuelle Maschinen

![Die Seite Virtuelle Maschinen mit jeder VM samt Host, Betriebszustand, Cluster, Ressourcenpool, CPU-Ready, CPU und Speicher](/docs/static/images/VMwareVirtualMachines.png)

Ausgeschaltete virtuelle Maschinen und Vorlagen werden ebenfalls aufgeführt. vCenter meldet CPU-Zähler nur für eingeschaltete VMs, daher zeigen ihre CPU-Spalten N/A statt einer irreführenden Null.

Die Seite einer VM sagt, was sie tut (**Wird ausgeführt**, **Ausgeschaltet**, **Vorlage** oder **Getrennt**, solange vCenter ihren Host nicht erreicht), und wo sie läuft, mit ihrem Host und ihrem Cluster einen Schritt entfernt. Ihre **Übersicht** zeigt **Erfordert Aufmerksamkeit** für die VM, ihre CPU, ihr CPU Ready, ihren Arbeitsspeicher und ihre Festplatte, die offenen Vorfälle und Warnungen der VM, welche der acht VM-Warnungen eingeschaltet sind, und ihre Details, mit der Angabe, wie viel ihres Arbeitsspeichers ausgelagert ist und ob der Host ihn gerade verschiebt (**Auslagerung jetzt**). **Metriken** zeigt ihre Diagramme.

### Datastores

![Die Seite Datastores mit jedem Datastore samt belegter und gesamter Kapazität und einem Auslastungsbalken](/docs/static/images/VMwareDatastores.png)

Die Seite eines Datastores sagt, wie voll er ist, über 90 % rot und über 80 % gelb, wie viel frei ist und, solange er wächst, wie viele Tage bleiben, bis er voll ist. Sie listet die offenen Vorfälle und Warnungen des Datastores auf und zeigt, welche seiner zwei Kapazitätswarnungen eingeschaltet sind.

### Cluster

Die Seite eines Clusters sagt, ob er **Fehlerfrei**, **Beeinträchtigt** oder **Fehlerhaft** ist: wie viele seiner Hosts effektiv sind, wie viel seiner effektiven CPU und seines effektiven Arbeitsspeichers seine Hosts nutzen und ob seine anderen Hosts die VMs seines größten Hosts übernehmen könnten (**Host-Ausfall**). Sein **Erfordert Aufmerksamkeit** schließt seine Hosts und deren VMs ein, seine Tabs **ESXi-Hosts** und **Virtuelle Maschinen** listen sie auf, und **Cluster-Warnungen** zeigt, welche seiner drei Warnungen eingeschaltet sind.

Eine Seite, deren Daten sich nicht lesen lassen, sagt das, mit **Erneut versuchen**, und eine Liste sagt es in ihrer Tabelle, mit **Aktualisieren**.

## Optional — ESXi-Syslog senden

Standardmäßig sendet der Agent nur Metriken, daher bleibt die Seite **Protokolle** des vCenter leer. ESXi-Hosts (und das vCenter selbst) können ihr Syslog an jeden Listener weiterleiten, und die mitgelieferte `otel-collector-config.yaml` enthält ein auskommentiertes Receiver-Paar `syslog` (TCP und UDP auf Port 5514, RFC 3164: das eigene Format von ESXi), verbunden mit einer auskommentierten Pipeline `logs`, die `vmware.vcenter.name` anhängt, damit die Logs bei Ihrem vCenter landen.

:::steps
### Die Receiver einschalten

Kommentieren Sie die beiden Receiver `syslog/*` und die Pipeline `logs` in `otel-collector-config.yaml` ein.

### Den Port öffnen

Kommentieren Sie den Block `ports:` in `docker-compose.yml` ein, damit der Rechner `5514/tcp` und `5514/udp` veröffentlicht, und führen Sie dann `docker compose up -d` aus. Mit systemd gibt es keinen Port zu veröffentlichen, da der Collector direkt auf dem Rechner lauscht: Führen Sie stattdessen `sudo systemctl restart oneuptime-vmware-agent` aus. Öffnen Sie den Port in der Firewall des Rechners für das ESXi-Managementnetz.

### Jeden ESXi-Host auf den Agent verweisen

Wählen Sie im vSphere Client den Host, öffnen Sie _Configure → System → Advanced System Settings_, bearbeiten Sie `Syslog.global.logHost` und setzen Sie es auf `udp://<agent-host>:5514` (oder `tcp://<agent-host>:5514`; trennen Sie mehrere Ziele durch Kommas). Erlauben Sie dann den ausgehenden Verkehr unter _Configure → System → Firewall → Edit → syslog_. Oder auf jedem Host mit `esxcli`:

```bash
esxcli system syslog config set --loghost='udp://<agent-host>:5514'
esxcli system syslog reload
esxcli network firewall ruleset set --ruleset-id=syslog --enabled=true
```

Mit PowerCLI für einen ganzen Cluster: `Get-VMHost | Get-AdvancedSetting -Name Syslog.global.logHost | Set-AdvancedSetting -Value 'udp://<agent-host>:5514' -Confirm:$false`.
:::

Ein Syslog-Receiver lauscht nur auf einem Transport, deshalb sind TCP und UDP zwei Receiver: Lassen Sie einen auskommentiert, wenn Sie nur den anderen brauchen. TLS-Syslog (`ssl://`) beenden Sie vor dem Agent; der Receiver selbst spricht einfaches TCP und UDP. Das Standard-Image des Collectors liest Syslog unverändert: Es ist kein eigenes Image nötig.

## Das vCenter mit Projekt-Labels versehen

Ein Ressourcenattribut, das mit `oneuptime.label.` beginnt, wird zu einem Projekt-Label am vCenter: `oneuptime.label.<dimension>=<value>` ist das Label `<dimension>:<value>`. Fügen Sie die Attribute dem Processor `resource` in `otel-collector-config.yaml` hinzu, neben `vmware.vcenter.name`:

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

Der Collector liest seine Konfiguration nur beim Start: Führen Sie `docker compose restart oneuptime-vmware-agent` aus, oder mit systemd `sudo systemctl restart oneuptime-vmware-agent`. Das vCenter zeigt dann die Labels `team:platform` und `env:production`. Labels werden ohne Rücksicht auf Groß- und Kleinschreibung verglichen, daher wird ein vorhandenes Label `Production` wiederverwendet statt dupliziert, und der Agent entfernt nie ein Label, das jemand in OneUptime hinzugefügt hat.

## Mehrere vCenter überwachen

Ein Agent liest ein vCenter. Um mehrere vom selben Rechner aus zu überwachen, installieren Sie jeden in einen eigenen Ordner, mit eigener `.env` und eigenen Containernamen, denn zwei Container können sich keinen Namen teilen:

```bash
INSTALL_DIR=/opt/oneuptime-vmware-agent-vcenter2 bash install.sh
```

Das Skript benennt die Container des Agents nach dem Ordner: `oneuptime-vmware-agent-vcenter2` und `oneuptime-vmware-ai-agent-vcenter2`. Um sie selbst zu wählen, setzen Sie `VMWARE_AGENT_CONTAINER_NAME` und `VMWARE_AI_AGENT_CONTAINER_NAME`, wenn Sie es ausführen. Es hinterlegt die Namen in der `.env` dieses Agents, sodass sie ein erneuter Aufruf des Skripts zum Aktualisieren des Agents beibehält, und ein Agent, dessen `container_name` Sie einmal in `docker-compose.yml` bearbeitet haben, behält diesen Namen. Geben Sie jedem Ordner einen eigenen Namen: Docker Compose benennt ein Projekt allein nach seinem Ordner, daher lehnt das Skript einen Ordner ab, der so heißt wie einer, in dem bereits anderswo ein Agent läuft. Setzen Sie bei Docker Compose stattdessen die Namen in der `.env` jedes Agents.

Die systemd-Unit geht von `/opt/oneuptime-vmware-agent` aus: Speichern Sie sie für einen anderen Ordner unter einem anderen Namen, etwa `oneuptime-vmware-agent-vcenter2.service`, und ändern Sie ihr `WorkingDirectory`. Übergeben Sie den Ordner mit `-d` an das Diagnoseskript.

Veröffentlicht der erste Agent den Port für [Syslog](#optional-esxi-syslog-senden), veröffentlichen Sie den des zweiten auf einem anderen, etwa `5515:5514`, und richten Sie die Hosts dieses vCenter darauf aus. Die Installation ohne Docker führt keinen Container aus: Ein zweiter Agent ist dort eine zweite Unit, unter einem anderen Namen gespeichert, deren `EnvironmentFile` und `ExecStart` ihren eigenen Ordner nennen und deren Collector seine eigenen Metriken auf einem anderen Port als `8890` meldet.

## Als systemd-Dienst ausführen

Auch die Docker-Installation kann unter systemd laufen, damit sie mit dem Rechner startet und bei einem Fehler neu startet. Ihre Unit umschließt Docker Compose und geht davon aus, dass der Agent in `/opt/oneuptime-vmware-agent` liegt, wo das Installationsskript ihn ablegt:

```bash
sudo curl -fsSL https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent.service -o /etc/systemd/system/oneuptime-vmware-agent.service
sudo systemctl daemon-reload
sudo systemctl enable --now oneuptime-vmware-agent
```

Die Installation ohne Docker ist bereits ein systemd-Dienst, mit einer eigenen Unit.

## Agent aktualisieren

Der Agent meldet die Collector-Version, die seine Dateien festlegen, als seine **Agent-Version**. Ist sie älter als die Version, die dieses OneUptime-Release festlegt, erscheint daneben ein Warnzeichen auf der Seite **Übersicht** des vCenter. Wählen Sie es aus, um diese Befehle zu sehen. Ein Agent, der installiert wurde, bevor seine Dateien eine Version meldeten, zeigt keine an, bis er auf diese Weise aktualisiert wurde.

Der Collector ist in `docker-compose.yml` festgelegt (oder, ohne Docker, durch das heruntergeladene Release), und seine Konfiguration ist eine Datei daneben; ein Pull allein bringt den Agent daher nicht voran:

:::tabs
@tab install.sh
Führen Sie `install.sh` erneut aus: Es verwendet jeden Wert Ihrer vorhandenen `.env` wieder (es wird nichts erneut abgefragt), erneuert `docker-compose.yml` und `otel-collector-config.yaml` und erstellt den Agent neu, damit der Collector seine neue Konfiguration liest. Ein Agent, der außerhalb von `/opt/oneuptime-vmware-agent` installiert ist, braucht seinen Ordner, `INSTALL_DIR=<folder> bash install.sh`, und behält seine Containernamen.

```bash
curl -fsSL https://oneuptime.com/install/vmware-agent -o install.sh
bash install.sh
```
@tab Docker Compose
Laden Sie im Ordner des Agents beide Dateien erneut herunter (und nehmen Sie Ihre Änderungen daran erneut vor), ziehen Sie dann die Images und erstellen Sie den Agent neu:

```bash
curl -fsSLO https://oneuptime.com/install/vmware-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
docker compose pull
docker compose up -d --force-recreate
```
@tab systemd
Führen Sie die Installationsbefehle erneut aus: Sie laden das Release, das dieses OneUptime festlegt, mit der neuesten `otel-collector-config.yaml` und Unit herunter und lassen Ihre `.env` unverändert (nehmen Sie Ihre Änderungen an der Konfiguration erneut vor). Starten Sie dann den Dienst neu:

```bash
cd "$(mktemp -d)"
VERSION=0.167.0   # the collector release the agent pins
ARCH=$(uname -m | sed 's/x86_64/amd64/;s/aarch64/arm64/')
curl -fL -o otelcol-contrib.tar.gz \
  https://github.com/open-telemetry/opentelemetry-collector-releases/releases/download/v${VERSION}/otelcol-contrib_${VERSION}_linux_${ARCH}.tar.gz
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
curl -fsSL -o oneuptime-vmware-agent.service \
  https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent-native.service

sudo install -d -m 0755 /opt/oneuptime-vmware-agent
sudo tar --no-same-owner --preserve-permissions -xzf otelcol-contrib.tar.gz -C /opt/oneuptime-vmware-agent otelcol-contrib
sudo install -m 0644 otel-collector-config.yaml /opt/oneuptime-vmware-agent/otel-collector-config.yaml
sudo install -m 0644 oneuptime-vmware-agent.service /etc/systemd/system/oneuptime-vmware-agent.service
sudo systemctl daemon-reload
sudo systemctl restart oneuptime-vmware-agent
```
:::

## Agent deinstallieren

:::tabs
@tab Docker Compose
```bash
cd /opt/oneuptime-vmware-agent
docker compose down
```
@tab systemd
```bash
sudo systemctl disable --now oneuptime-vmware-agent
sudo rm /etc/systemd/system/oneuptime-vmware-agent.service
sudo systemctl daemon-reload
sudo rm -r /opt/oneuptime-vmware-agent
```
:::

Entfernen Sie dann die Berechtigung des Benutzers `oneuptime` im vCenter, wenn Sie sie nicht mehr brauchen, und den eigenen Benutzer des KI-Agents, falls Sie einen angelegt haben.

## KI-Agent

Die `docker-compose.yml` des Agents führt außerdem den **VMware-KI-Agent** aus, `oneuptime-vmware-ai-agent` (Image `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`). Während OneUptime AI einen Vorfall oder eine Warnung auf diesem vCenter untersucht, führt sie darüber lesende `govc`-Befehle aus — `govc vm.info web-01`, `govc events -n 50 /DC/vm/web-01`, `govc metric.sample -n 12 /DC/vm/web-01 cpu.usage.average` — und wendet, nur wenn Sie es erlauben, Korrekturen an, etwa eine VM wieder einzuschalten. Er registriert sich wie der Collector als das vCenter namens `VMWARE_VCENTER_NAME` und erscheint in OneUptime auf der Seite **KI → KI-Agent** des vCenter.

- **KI-Untersuchungen sind standardmäßig aktiviert.** Sobald der Agent verbunden ist, untersucht OneUptime AI Vorfälle und Warnungen auf diesem vCenter mit ihm, und die Seite **Übersicht** des vCenter zeigt den Status des Agents an. Zum Beenden setzen Sie `ONEUPTIME_AI_INVESTIGATION=false` dort, wo der Agent läuft (**Ändern** unter **Was die KI tun darf** auf der Seite des KI-Agents zeigt, wie), oder lassen den Agent weg.
- **Die vSphere-Rolle ist die harte Grenze.** Untersuchungen melden sich als der Benutzer **Read-Only** des Collectors an (`VCENTER_USERNAME` / `VCENTER_PASSWORD`), der lesen kann und sonst nichts. Korrekturen brauchen einen eigenen Benutzer des KI-Agents, dessen Rolle VMs ein- und ausschalten und zurücksetzen darf (`VirtualMachine.Interact.PowerOn`, `PowerOff` und `Reset`), nur auf den Ordnern zugewiesen, die die KI korrigieren darf, und gesetzt als `ONEUPTIME_AI_VCENTER_USERNAME` / `ONEUPTIME_AI_VCENTER_PASSWORD`.
- Er ist **schreibgeschützt**, sofern Sie nicht `ONEUPTIME_AI_ALLOW_WRITES=true` setzen; `ONEUPTIME_AI_WRITE_TARGETS` (VM- und Hostnamen oder Inventarpfade) begrenzt, was eine Korrektur antasten darf. Er ändert nie die VM, die nach dem Host in `VCENTER_ENDPOINT` benannt ist — normalerweise die vCenter-Appliance —, und kennt die Appliance nur unter diesem Namen: Ist `VCENTER_ENDPOINT` eine IP-Adresse oder hat die VM der Appliance einen anderen Namen, tragen Sie diese VM in `ONEUPTIME_AI_PROTECTED_TARGETS` ein, zusammen mit der VM, auf der der Agent läuft. `ONEUPTIME_AI_FIXES` in derselben `.env` legt fest, wie Korrekturen ablaufen — `ask-for-approval` (ein Mensch genehmigt jede), `automatic` oder `bypass-approval` —, und die Seite des KI-Agents zeigt es schreibgeschützt an ([Was die KI tun darf, vom Agent festgelegt](/docs/ai/infrastructure-ai-agents#was-die-ki-tun-darf-vom-agenten-festgelegt)).
- Um das Zertifikat des vCenter zu prüfen, statt die Prüfung zu überspringen, hängen Sie seine CA in den Container ein und setzen `VCENTER_CA_FILE`; bei einem vCenter mit mehreren Rechenzentren setzen Sie `GOVC_DATACENTER`.
- Er läuft als UID 1000 ohne Capabilities und führt nie Gastoperationen, Snapshots, `esxcli` oder irgendetwas aus, das eine VM erstellt oder zerstört. Löschen Sie den Dienst `oneuptime-vmware-ai-agent` aus `docker-compose.yml`, wenn Sie OneUptime AI nicht verwenden.
- Die Installation ohne Docker hat keinen KI-Agent: Er wird nur als Container-Image ausgeliefert. Um einen hinzuzufügen, führen Sie ihn mit Docker auf einem beliebigen Rechner aus, der das vCenter erreicht — laden Sie `docker-compose.yml` herunter, schreiben Sie daneben eine `.env` mit den Einstellungen aus `/opt/oneuptime-vmware-agent/.env`, in einfachen Anführungszeichen, wie Docker Compose sie verlangt, und starten Sie den KI-Agent allein mit `docker compose up -d oneuptime-vmware-ai-agent` (nicht den Collector, der bereits läuft).

Was er ausführen darf, wie Korrekturen funktionieren und wie Sie Fehler beheben: [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents#vmware-vcenter). Das README des Agents enthält die genauen Befehle für die Rolle für Korrekturen.

## Fehlerbehebung

:::details Zuerst das Diagnoseskript ausführen
Der Agent bringt ein Skript mit, [`troubleshoot.sh`](https://oneuptime.com/install/vmware-agent/troubleshoot.sh), das die ganze Kette prüft: die Container-Laufzeit, ob das vCenter antwortet und die Zugangsdaten akzeptiert, den an jede Metrik gehängten vCenter-Namen, die Form des Tokens, die eigenen Metriken des Collectors und ob OneUptime den Ingestion-Schlüssel akzeptiert. Diese letzte Prüfung zählt am meisten. OneUptime lehnt einen falschen Schlüssel mit `401` ab (`422` für einen deaktivierten Schlüssel oder einen Browser-Schlüssel), und der Collector behandelt beides als dauerhaft: Er verwirft den Batch und protokolliert einen Fehler `Exporting failed`, der leicht zu übersehen ist, während der Container gesund bleibt. Das Skript fragt `GET <url>/otlp/v1/validate` aus dem Netzwerk des Agents ab, um direkt `200` (gültig) oder `401` (ungültig) zu erhalten, weicht auf älteren Servern auf `POST /fluentd/v1/logs` aus und fragt `<VCENTER_ENDPOINT>/sdk/vimServiceVersions.xml` auf dieselbe Weise ab, sodass DNS-, Firewall- und TLS-Fehler genau so erscheinen, wie der Collector auf sie trifft.

```bash
curl -fsSL https://oneuptime.com/install/vmware-agent/troubleshoot.sh -o troubleshoot.sh
bash troubleshoot.sh    # add -d <dir> if you installed outside /opt/oneuptime-vmware-agent
```

Es endet mit einem Urteil, das die wahrscheinlichste Ursache nennt.
:::

:::details Ohne Docker installiert
Das Diagnoseskript braucht Docker. Ohne Docker läuft der Collector direkt auf dem Rechner; prüfen Sie dieselbe Kette daher direkt: den Dienst und sein Log, die API des vCenter auf dem Netzwerkweg des Collectors, ob OneUptime den Ingestion-Schlüssel akzeptiert (`"valid":true` mit `"keyType":"Server"`) und die eigenen Zähler des Collectors, die er auf `127.0.0.1:8890` statt auf `8888` bereitstellt, damit er neben einem anderen Collector laufen kann:

```bash
systemctl status oneuptime-vmware-agent --no-pager
sudo journalctl -u oneuptime-vmware-agent -n 100 --no-pager
curl -sk https://<vcenter-host>/sdk/vimServiceVersions.xml
curl -s -H "x-oneuptime-token: <key>" https://<oneuptime-host>/otlp/v1/validate
curl -s http://127.0.0.1:8890/metrics | grep -E 'otelcol_(receiver_accepted|exporter_sent|exporter_send_failed)_metric_points'
```

Das Log liest sich wie das des Containers, daher gelten die Einträge unten. Ein Dienst, der ständig neu startet, protokolliert den Grund: `Failed with result 'resources'` bedeutet, dass systemd `/opt/oneuptime-vmware-agent/.env` nicht lesen kann, und `cannot unmarshal the configuration` oder `requires positive value` bedeutet, dass ein Wert darin keiner ist, den der Collector annimmt. systemd liest `.env` nach eigenen Regeln, und ältere Versionen (etwa die von RHEL 8) verwerfen einen Backslash sogar in einfachen Anführungszeichen: Setzen Sie Benutzername und Passwort in doppelte Anführungszeichen, wobei jedes `\` als `\\` und jedes `"` als `\"` geschrieben wird – die eine Form, die jede Version so liest, wie sie geschrieben ist. Da der Collector dem CA-Speicher des Rechners vertraut, können Sie die TLS-Prüfung eingeschaltet lassen: Legen Sie das Stammzertifikat des vCenter (die `.0`-Dateien unter `certs/lin/` in `https://<vcenter>/certs/download.zip`) in `/usr/local/share/ca-certificates/`, mit einem `.crt`-Namen, und führen Sie unter Debian und Ubuntu `update-ca-certificates` aus, oder in `/etc/pki/ca-trust/source/anchors/` und führen Sie unter RHEL `update-ca-trust` aus; starten Sie dann den Dienst neu.
:::

:::details Es erscheint kein vCenter in OneUptime
1. Lesen Sie die Logs des Collectors: `docker logs oneuptime-vmware-agent`. Ein Anmeldefehler (`incorrect user name or password`, `InvalidLogin`) bedeutet falsche Zugangsdaten, `x509: certificate signed by unknown authority` bedeutet, dass die TLS-Prüfung gegen ein selbstsigniertes Zertifikat eingeschaltet ist, `connection refused` oder `no such host` bedeutet einen falschen `VCENTER_ENDPOINT`, und ein `401` beim Export bedeutet einen falschen Ingestion-Schlüssel.
2. Prüfen Sie, ob das vCenter aus dem Netzwerk des Agents antwortet. Das Collector-Image hat weder Shell noch curl; fragen Sie daher aus einem Container in seinem Netzwerk: `docker run --rm --network container:oneuptime-vmware-agent curlimages/curl -sk https://<vcenter-host>/sdk/vimServiceVersions.xml` sollte ein XML-Dokument ausgeben, das `urn:vim25` nennt.
3. Prüfen Sie, ob `VMWARE_VCENTER_NAME` gesetzt ist: Das vCenter wird über sein Ressourcenattribut `vmware.vcenter.name` gefunden.
4. Warten Sie ein Erfassungsintervall ab: Es wird nichts gesendet, bis der erste vollständige Durchlauf des Inventars abgeschlossen ist.
:::

:::details Das vCenter wird als getrennt angezeigt
Ein vCenter wird als getrennt angezeigt, wenn OneUptime 15 Minuten lang nichts von ihm empfangen hat; OneUptime prüft alle 5 Minuten, und Zeit, in der es selbst keine Daten empfing, zählt nicht. Prüfen Sie, ob der Collector läuft, ob seine Logs keine Exportfehler zeigen und ob eine Erfassung innerhalb von `VCENTER_COLLECTION_INTERVAL` abgeschlossen wird (siehe den Eintrag zu großen Inventaren unten). Mit seinen nächsten Daten wird das vCenter wieder als verbunden angezeigt. Ein vCenter, das eine [Sonde](/docs/telemetry/vmware-agentless) seltener als alle 5 Minuten erfasst, wird erst als getrennt angezeigt, wenn zwei Erfassungen hintereinander fehlen.
:::

:::details x509- oder TLS-Fehler
vCenter-Appliances legen ein Zertifikat vor, das ihre eigene VMCA ausgestellt hat und dem kein Docker-Image vertraut. Setzen Sie entweder `VCENTER_INSECURE_SKIP_VERIFY=true` (die praktische Wahl in einem privaten Managementnetz), oder ersetzen Sie das Maschinenzertifikat des vCenter durch eines von einer CA, der das Collector-Image vertraut. Verweisen Sie den Endpunkt **nicht** auf eine `http://`-URL: vCenter liefert seine API nur über HTTPS.
:::

:::details vCenter lehnt die Anmeldung ab (401 oder InvalidLogin)
Verwenden Sie den vollständigen Principal — `oneuptime@vsphere.local` oder `DOMAIN\user` / `user@domain.example` für eine Active-Directory-Identitätsquelle — und prüfen Sie, wie das Passwort in `.env` geschrieben ist. Docker Compose v2 expandiert `$VAR`-Verweise in Werten ohne und mit doppelten Anführungszeichen und liest ein Leerzeichen gefolgt von `#` als Beginn eines Kommentars; ein Passwort, das `$`, `#`, Leerzeichen oder Anführungszeichen enthält, muss daher in einfachen Anführungszeichen stehen — `VCENTER_PASSWORD='p@ss$word'` —, und genau das schreibt `install.sh`. Ein Passwort, das selbst ein einfaches Anführungszeichen enthält, kommt in doppelte Anführungszeichen, wobei jedes `$` als `$$` geschrieben und `"` / `\` mit einem Backslash maskiert wird. Ein gesperrtes Konto (zu viele Fehlversuche) lehnt auch ein korrektes Passwort ab: Prüfen Sie _Administration → Single Sign On → Users and Groups_.
:::

:::details Hosts erscheinen, aber keine VMs, Datastores oder Cluster (NoPermission)
Die Rolle Read-Only wurde auf dem vCenter-Objekt ohne **Propagate to children** zugewiesen oder auf einem engeren Objekt als der vCenter-Wurzel. Objekte, die der Benutzer nicht sehen kann, werden stillschweigend ausgelassen. Korrigieren Sie die Berechtigung auf dem obersten vCenter-Objekt mit eingeschalteter Weitergabe; die nächste Erfassung füllt das Inventar.
:::

:::details Jede VM wird als ausgeschaltet angezeigt
Der Betriebszustand einer VM wird aus `vcenter.vm.cpu.*`-Datenpunkten abgeleitet, die in derselben Erfassung ankommen wie ihre Speicher- und Festplatten-Datenpunkte (siehe [Betriebszustand von VMs](#betriebszustand-von-vms)). Haben Sie `sending_queue.batch` geändert und eine `max_size` ungleich null gesetzt, wird ein großes Inventar auf mehrere Exporte verteilt, und die CPU-Datenpunkte landen in einer anderen Anfrage als der Rest: Stellen Sie die mitgelieferten Batch-Einstellungen wieder her.
:::

:::details Ein Host zeigt Reagiert nicht oder Keine Nutzung gemeldet
vCenter meldet für den Host keine CPU- oder Arbeitsspeichernutzung, er ist also nicht mit vCenter verbunden oder läuft nicht (siehe [Was der Status eines Hosts sagt](#was-der-status-eines-hosts-sagt)). Bei **Reagiert nicht** prüfen Sie das Out-of-Band-Management des Hosts (iDRAC, iLO oder BMC) auf einen Strom- oder Hardwarefehler und sein Verwaltungsnetz, dann, ob vSphere HA seine VMs neu gestartet hat. **Keine Nutzung gemeldet** bedeutet, dass sein Rechenzentrum den Kontakt zu einem Host verloren hat und andere ausgeschaltet oder im Standby sind, oder dass seine Zählungen noch nicht angekommen sind: Die Ansicht **Hosts and Clusters** in vCenter sagt, was für diesen Host gilt.
:::

:::details Große Inventare: langsame Erfassungen, Fehler mit vpxd.stats.maxQueryMetrics
Jede Erfassung durchläuft das gesamte Inventar und stellt eine Leistungsabfrage pro Objekt-Batch. Für vCenter mit Tausenden von VMs:

- Erhöhen Sie `VCENTER_COLLECTION_INTERVAL` auf `5m` oder `10m`. Eine Erfassung, die länger als das Intervall dauert, wird übersprungen, nicht überlappt; ein zu kurzes Intervall hinterlässt also nur Lücken.
- Der Receiver fragt bis zu `max_query_metrics: 256` Entitäten pro Leistungsabfrage an. vCenter begrenzt das mit `vpxd.stats.maxQueryMetrics` (in vCenter 7 und 8 standardmäßig 256). Hat ein Administrator den Wert gesenkt, protokolliert der Collector `The maximum number of performance metrics per query exceeded`: Senken Sie `max_query_metrics` in `otel-collector-config.yaml` entsprechend, oder erhöhen Sie die vCenter-Einstellung unter _vCenter → Configure → Advanced Settings_.
- Behalten Sie den Speicher des Collectors im Blick: Der mitgelieferte `memory_limiter` erlaubt 512 MiB. Meldet das Log, dass der Limiter Daten verwirft, erhöhen Sie `limit_mib` (und geben Sie dem Container mehr Speicher).
:::

:::details Einen eigenständigen ESXi-Host überwachen (ohne vCenter)
Verweisen Sie `VCENTER_ENDPOINT` auf den Host selbst (`https://esxi01.example.com`), mit einem lokalen ESXi-Benutzer, der die Rolle Read-Only hat. Alles, was ein Host weiß, wird erfasst: der Host, seine VMs, Datastores und Ressourcenpools. Ein eigenständiger Host hat kein Rechenzentrums- oder Cluster-Objekt, daher bleiben diese Seiten leer, und er hat keine vCenter-REST-API, daher meldet das Diagnoseskript die Prüfung der Zugangsdaten als nicht eindeutig (das Log des Collectors hat dort die Antwort).
:::

:::details Metriken landen beim falschen vCenter
OneUptime registriert ein vCenter über sein `vmware.vcenter.name`, das der Agent aus `VMWARE_VCENTER_NAME` nimmt. Eine Änderung nach den ersten Daten legt ein zweites vCenter an, statt das erste umzubenennen.
:::

:::details Metriken ohne den Agent senden
vSphere hat keinen eigenen OpenTelemetry-Push; der Agent (oder ein beliebiger OpenTelemetry Collector mit dem Receiver `vcenter`) ist daher der Weg hinein. Betreiben Sie bereits Collectors, fügen Sie den Receiver `vcenter` einem davon hinzu, statt diesen Agent zu betreiben: Kopieren Sie den Receiver `vcenter` und den Processor `resource` aus der mitgelieferten `otel-collector-config.yaml` in Ihre eigene Konfiguration. Das Ressourcenattribut `vmware.vcenter.name` registriert das vCenter in OneUptime, und das Löschen von `service.name` / `service.instance.id` verhindert, dass die Daten unter einem Service abgelegt werden: Behalten Sie beides.
:::

## Nächste Schritte

:::cards
- [VMware-Überwachung](/docs/monitor/vmware-monitor): Alarmieren bei Hosts, VMs, Datastores, Clustern, Rechenzentren und vSAN.
- [VMware ohne Agent](/docs/telemetry/vmware-agentless): Stattdessen eine Sonde das vCenter erfassen lassen.
- [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents): Was der VMware-KI-Agent ausführen darf und wie Korrekturen funktionieren.
- [Host-OpenTelemetry-Collector](/docs/telemetry/host-otel-collector): Die Sicht des Betriebssystems innerhalb der VMs oder auf den Rechner des Agents.
:::
