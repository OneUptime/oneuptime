# KI-Agenten für die Infrastruktur

OneUptime AI kann beim Untersuchen eines Vorfalls oder einer Warnung mehr betrachten als Ihre Telemetrie. Ein kleiner Agent, der neben einer Ihrer Ressourcen installiert ist – einem Docker- oder Podman-Host, einem Docker-Swarm-Cluster, einem Proxmox-Cluster, einem VMware vCenter, einem Ceph-Cluster, einem XCP-ng-Pool, einem Datenbankserver oder einem Linux-Host –, führt die nur lesenden Befehle aus, die OneUptime AI anfordert, etwa `docker logs --tail 200 web`, `pvesh get /cluster/status`, `ceph health detail`, `db long-queries --min-seconds 30` oder `journalctl -u nginx -n 200 --no-pager`, und schickt die Ausgabe zurück, sodass die Ursachenanalyse zitiert, was die Ressource selbst sagt. Wenn Sie es erlauben, wendet derselbe Agent auch Korrekturen an – einen Container neu starten, eine VM starten, eine OSD wieder als in markieren –, jede von einer Befehlsrichtlinie in eine Stufe eingeordnet und, sofern Sie nichts anderes wählen, zuerst von einem Menschen genehmigt. KI fragen, auf der Seite der Ressource geöffnet, führt dieselben nur lesenden Befehle aus, wenn Sie darum bitten (siehe [KI fragen](/docs/ai/ask-ai)).

Ein AWS-Konto, ein Azure-Abonnement oder ein Google-Cloud-Projekt braucht für eine Untersuchung keinen Agenten: OneUptime liest es live über die nur lesende Verbindung, mit der es verbunden wurde. Nur seine Korrekturen brauchen einen, den Cloud-KI-Agenten, der im Konto selbst läuft und mit einem einzigen Befehl von der Seite des Kontos aus eingerichtet wird (siehe [In einem Cloud-Konto](#in-einem-cloud-konto)).

Diese Agenten sind die **Ressourcen-KI-Agenten**. Die Dashboard-Seite jeder Ressource hat einen Abschnitt **KI** mit drei Seiten:

- **Einblicke** – was OneUptime AI in den letzten 30 Tagen über die Ressource herausgefunden hat: die Probleme, die immer wiederkehren, und warum, mit dem, was die KI gefunden hat, und dem Schritt, den sie vorschlägt, die Teile der Ressource hinter den meisten davon, Korrekturen, die nicht geholfen haben oder auf Genehmigung warten, was die KI selbst behoben hat, und die Risiken, die entdeckt wurden, bevor jemand alarmiert wurde – mit dem, was die KI dort selbst getan hat, als Fußnote. Die Seite funktioniert wie die eines Clusters – siehe [Was die KI auf einem Cluster gelernt hat](/docs/ai/ai-sre#was-die-ki-auf-einem-cluster-gelernt-hat).
- **Protokolle** – alles, was OneUptime AI auf der Ressource getan hat, das Neueste zuerst: jede Untersuchung mit ihrem Vorfall oder ihrer Warnung und ihrer Zusammenfassung, jede Korrektur, die OneUptime AI vorgeschlagen oder ausgeführt hat, und jeder Befehl, den es über den Agenten geschickt hat. (Diese Seite hieß früher Einblicke.) Sie listet die Befehle, die Sie lesen dürfen: Die, die OneUptime AI für den KI-Chat einer anderen Person oder zu einem privaten Vorfall oder einer privaten Warnung ausgeführt hat, die Sie nicht lesen dürfen, fehlen, und die Seite sagt, wie viele es sind.
- **KI-Agent** – ob der Agent verbunden ist, was die KI auf der Ressource tun darf (untersuchen, und wie Korrekturen laufen), alles, was Aufmerksamkeit braucht, mit dem Schritt, der es behebt, und im Menü **⋯** neben dem Status des Agenten **Verbindung testen** und **Agent zurücksetzen**.

Die **Übersicht** der Ressource endet mit einer Karte **KI-Agent**, die die Seite des KI-Agenten zusammenfasst: ob der Agent verbunden ist, ob die Untersuchung eingeschaltet ist, wie Korrekturen laufen (**Aus**, **Genehmigung anfordern**, **Automatisch** oder **Genehmigung umgehen**) und was Aufmerksamkeit braucht, mit einem Link zur Seite des KI-Agenten, wo all das geändert wird.

:::cards
- [Unterstützte Ressourcen](#unterstützte-ressourcen): Dreizehn Arten von Ressourcen, ein Image.
- [Einen KI-Agenten installieren](#einen-ki-agenten-installieren): Neben einem Collector, den Sie bereits betreiben, auf einem Linux-Host oder mit einem einzigen Befehl in einem Cloud-Konto.
- [So funktionieren Korrekturen](#so-funktionieren-korrekturen): Was von selbst laufen darf, was auf einen Menschen wartet und was nie läuft.
- [Sicherheitsmodell](#sicherheitsmodell): Drei Prüfungen für jeden Befehl und keine Anmeldedaten von OneUptime.
:::

## So funktioniert es

Der Agent wartet nie auf eine Verbindung von OneUptime: Er ruft OneUptime selbst auf, fragt nach Arbeit und führt nur aus, was seine eigene Kopie der Befehlsrichtlinie erlaubt, mit den Anmeldedaten, die er bereits hat.

```mermaid title="Wie ein Befehl Ihre Ressource erreicht"
flowchart TB
    A["OneUptime AI braucht<br/>einen Befehl"] --> Q["OneUptime prüft ihn<br/>und reiht ihn ein"]
    Q --> G["Der Agent wartet auf<br/>Arbeit und nimmt sie"]
    G --> C{"Erlaubt es die eigene<br/>Richtlinie des Agenten?"}
    C -->|"ja"| R["Er führt das Programm<br/>mit seinen eigenen<br/>Anmeldedaten aus"]
    C -->|"nein"| X["Abgelehnt, bevor<br/>etwas läuft"]
    R --> O["Die Ausgabe, maskiert,<br/>zurück an OneUptime AI"]
```

## Verhältnis zum Kubernetes-KI-Agenten

Kubernetes-Cluster haben einen eigenen Agenten, den Kubernetes-KI-Agenten, der mit dem Helm-Chart des Kubernetes-Agenten installiert wird – siehe [Clusterzugriff – OneUptime AI kubectl ausführen lassen](/docs/ai/ai-sre#clusterzugriff-oneuptime-ai-kubectl-ausführen-lassen). Nichts auf dieser Seite ändert ihn. Die Ressourcen-KI-Agenten folgen demselben Aufbau:

- **Dieselben Stufen und Modi.** Jeder Befehl ist **Read**, **SafeWrite**, **RiskyWrite** oder **Denied**, und Korrekturen sind **Aus**, **Genehmigung anfordern**, **Automatisch** oder **Genehmigung umgehen**, mit derselben Bedeutung wie auf einem Cluster.
- **Dieselben drei Prüfungen.** Dieselbe Befehlsrichtlinie wird von den KI-Tools von OneUptime durchgesetzt, erneut, wenn OneUptime den Befehl einreiht, und noch einmal vom Agenten, bevor er irgendetwas ausführt.
- **Dieselbe Regel für Anmeldedaten.** Der Agent verwendet nur, was ihm seine eigene Umgebung und seine Mounts geben. OneUptime schickt ihm nie Anmeldedaten.
- **Dieselben Standardwerte.** KI-Untersuchungen sind standardmäßig eingeschaltet: Eine Ressource beginnt wie ein Cluster mit eingeschalteter Untersuchung und ausgeschalteten Korrekturen, sodass OneUptime AI mit ihrem Agenten untersucht, sobald er sich verbindet, und nichts ändert, bis jemand Korrekturen erlaubt (siehe [Mit OneUptime verbinden](#mit-oneuptime-verbinden)).

Was sich unterscheidet:

- **Ein Image für jede Ressource.** `oneuptime/resource-ai-agent` bedient alle dreizehn Arten von Ressourcen, und `ONEUPTIME_AI_AGENT_RESOURCE_TYPE` sagt, welche ein Agent bedient. Er läuft als ein weiterer Container neben dem Collector der Ressource oder in dem Cloud-Konto, das er bedient, nicht aus einem Helm-Chart.
- **Schreibzugriff ist eine Umgebungsvariable.** Erst `ONEUPTIME_AI_ALLOW_WRITES=true` am Agenten lässt ihn überhaupt Korrekturen anwenden, und `ONEUPTIME_AI_WRITE_TARGETS` begrenzt, welche Container, Dienste, VMs, OSDs, Sitzungen oder Units sie berühren dürfen. Auf einem Cluster tun das das RBAC des Charts und `aiAgent.remediation.namespaces`.

Wie der Kubernetes-KI-Agent ist ein Ressourcen-KI-Agent kein Runner. Er erscheint nie unter Runbooks → Runner und wird nie als Bash- oder SSH-Host für Runbooks verwendet.

## Unterstützte Ressourcen

| Ressource | `ONEUPTIME_AI_AGENT_RESOURCE_TYPE` | Agent | Registriert sich als (die Variable des Collectors) | Führt aus | Erreicht die Ressource über |
| -------------------- | ---------------------------------- | --------------------- | ----------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------- |
| Docker-Host | `docker` | Docker-KI-Agent | `DOCKER_HOST_NAME` | `docker` | den Docker-Socket, `/var/run/docker.sock` |
| Podman-Host | `podman` | Podman-KI-Agent | `PODMAN_HOST_NAME` | `docker`, über die Docker-kompatible API von Podman | den Podman-Socket, `/run/podman/podman.sock` |
| Docker-Swarm-Cluster | `docker-swarm` (oder `swarm`) | Docker-Swarm-KI-Agent | `DOCKER_SWARM_CLUSTER_NAME` | `docker` | den Docker-Socket eines Manager-Knotens |
| Proxmox-Cluster | `proxmox` | Proxmox-KI-Agent | `PROXMOX_CLUSTER_NAME` | `pvesh`-Befehle, an die Proxmox-VE-API gesendet (im Agenten gibt es kein `pvesh`-Binary) | `https://PVE_HOST:8006/api2/json`, mit einem Proxmox-API-Token |
| VMware vCenter | `vmware` (oder `vcenter`) | VMware-KI-Agent | `VMWARE_VCENTER_NAME` | `govc` | die API von vCenter, mit einem vSphere-Benutzer |
| Ceph-Cluster | `ceph` | Ceph-KI-Agent | `CEPH_CLUSTER_NAME` | `ceph` | die Monitore, mit einer `ceph.conf` und dem Keyring des eigenen Clients des Agenten |
| Datenbankserver | `database` (oder `db`) | Datenbank-KI-Agent | `DATABASE_SERVER_ID` oder `DATABASE_SYSTEM` + `DATABASE_SERVER_ADDRESS` + `DATABASE_SERVER_PORT` | `db` – eine Operation aus einem festen Diagnosekatalog, nie SQL | den eigenen Treiber der Datenbank, mit einem Datenbank-Login |
| Host | `host` | Host-KI-Agent | `HOST_NAME` (leer: der eigene Hostname des Hosts) | `systemctl`, `journalctl`, `df`, `free`, `uptime`, `ps`, `ss`, `ip`, `dmesg`, `lsblk`, `cat`, `top`, `uname`, `hostnamectl`, `timedatectl`, `kill` | `nsenter` in die Namespaces des Hosts, aus einem privilegierten Container |
| AWS-Konto | `aws` | Cloud-KI-Agent | `AWS_ACCOUNT_ID` (leer: das Konto, in dem er läuft) | `cloud` – eine Operation aus einem festen Katalog, nie ein `aws`-Befehl | die AWS-APIs, mit eigenen IAM-Rollen |
| Azure-Abonnement | `azure` | Cloud-KI-Agent | `AZURE_SUBSCRIPTION_ID` (sein Einrichtungsbefehl setzt sie) | `cloud` – eine Operation aus einem festen Katalog, nie ein `az`-Befehl | Azure Resource Manager, als verwaltete Identität seiner Container App |
| Google-Cloud-Projekt | `gcp` (oder `google-cloud`) | Cloud-KI-Agent | `GOOGLE_CLOUD_PROJECT` (leer: das Projekt, in dem er läuft) | `cloud` – eine Operation aus einem festen Katalog, nie ein `gcloud`-Befehl | die Google-Cloud-APIs, als eigenes Dienstkonto |
| OpenStack-Cloud | `openstack` | OpenStack-KI-Agent | `OPENSTACK_CLOUD_NAME` | `openstack`-Befehle (im Agenten gibt es kein `openstack`-Binary). Er liest nur, bis Sie sich für [Korrekturen](#korrekturen-auf-openstack-clouds) entscheiden | die APIs der Cloud, mit der Application Credential in `clouds.yaml` |
| XCP-ng-Pool | `xcp-ng` (oder `xcpng`, `xen-orchestra`) | XCP-ng-KI-Agent | `XCP_NG_POOL_ID` (leer: der eine Pool, den sein Lese-Token sehen kann) | `xo-cli`-REST-Befehle (im Agenten gibt es kein `xo-cli`-Binary). Er liest nur, bis Sie [Korrekturen](#korrekturen-auf-xcp-ng-pools) erlauben | die REST-API von Xen Orchestra, mit einem Token eines nur lesenden Xen-Orchestra-Benutzers |

Datenbankserver: Der Datenbank-KI-Agent hat Diagnosen für PostgreSQL, MySQL (sowie MariaDB und Percona Server), Redis (sowie Valkey, KeyDB und Dragonfly) und MongoDB. Für jede andere Engine führt er nichts aus und sagt das auf der Seite des KI-Agenten der Datenbank.

**Verbindung testen** im Menü **⋯** neben dem Status des Agenten auf der Seite des KI-Agenten führt diese nur lesenden Befehle über den Agenten aus und zeigt ihre Ausgabe in der Karte des Agenten:

| Ressource | Verbindung testen führt aus |
| -------------------- | ---------------------------------------------------- |
| Docker-Host | `docker version`, `docker info` |
| Podman-Host | `docker version`, `docker info` |
| Docker-Swarm-Cluster | `docker version`, `docker node ls` |
| Proxmox-Cluster | `pvesh get /version`, `pvesh get /cluster/status` |
| VMware vCenter | `govc about` |
| Ceph-Cluster | `ceph health`, `ceph versions` |
| Datenbankserver | `db ping`, `db version` |
| Host | `uptime`, `systemctl list-units --failed --no-pager` |
| AWS-Konto | `cloud whoami` |
| Azure-Abonnement | `cloud whoami` |
| Google-Cloud-Projekt | `cloud whoami` |
| OpenStack-Cloud | `openstack endpoint list`, `openstack compute service list` |
| XCP-ng-Pool | `xo-cli rest get pools fields=name_label,master,HA_enabled`, `xo-cli rest get hosts fields=name_label,power_state,enabled` |

Auf einem Docker-Swarm-Worker schlägt `docker node ls` fehl: Der Docker-Swarm-KI-Agent muss auf einem Manager-Knoten laufen. Einer, der auf einem Worker gestartet wurde, registriert sich erst dann für den Cluster, wenn sein Knoten ein Manager ist, und der Docker-Swarm-Installer lässt ihn auf einem Knoten weg, der kein Manager ist.

Bei einem Cloud-Konto zeigt `cloud whoami` das Konto, in dem der Cloud-KI-Agent handelt, und als wen er angemeldet ist, ob er etwas ändern darf, welche Änderungen er vornehmen darf und welches Tag er voraussetzt, falls eines. Bei Azure und Google Cloud nennt es auch die Identität, als die seine Änderungen laufen, und ob der Agent sich als sie anmelden darf. Kann der Agent lesen, sich aber nicht als das anmelden, als was seine Änderungen laufen, sagt der Test als Warnung, dass das Lesen funktioniert, Änderungen aber fehlschlagen, und was zu beheben ist.

## Einen KI-Agenten installieren

Jeder Ressourcen-KI-Agent ist dasselbe Image, `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`. Neben einem Collector oder auf einem Host braucht er nichts im Dashboard: Sobald er läuft, registriert er sich bei OneUptime und erscheint innerhalb einer Minute auf der Seite des KI-Agenten der Ressource. Der Agent eines Cloud-Kontos läuft im Konto selbst, gestartet mit einem einzigen Befehl, den die Seite des Kontos für ihn schreibt (siehe [In einem Cloud-Konto](#in-einem-cloud-konto)).

### Neben einem Collector

Bei Docker, Podman, Docker Swarm, Proxmox, VMware, Ceph, OpenStack, XCP-ng und Datenbankservern läuft der Agent neben dem Collector, den Sie für diese Ressource bereits verwenden, und teilt dessen `.env`: Er hat bereits `ONEUPTIME_URL`, den Ingestion-Schlüssel und den Namen der Ressource. Die `docker-compose.yml` jedes Collectors liefert den Agenten als einen weiteren Dienst mit, und dessen `install.sh` startet ihn.

| Ressource | Collector | KI-Agent-Dienst (und Container) | Wo er eingerichtet wird |
| -------------------- | ----------------------------------------------------------- | --------------------------------- | ------------------------------------------------------------------------------------- |
| Docker-Host | [Docker-Agent](/docs/telemetry/docker-host#ki-agent) | `oneuptime-docker-ai-agent` | `agents/DockerAgent/docker-compose.yml`; `install.sh` startet ihn als zweiten Container |
| Podman-Host | [Podman-Agent](/docs/telemetry/podman-host#ki-agent) | `oneuptime-podman-ai-agent` | `agents/PodmanAgent/docker-compose.yml`; `install.sh` startet ihn als zweiten Container |
| Docker-Swarm-Cluster | [Docker-Swarm-Agent](/docs/telemetry/docker-swarm#ki-agent) | `oneuptime-docker-swarm-ai-agent` | `agents/DockerSwarmAgent/docker-compose.yml`, auf einem Manager-Knoten |
| Proxmox-Cluster | [Proxmox-Agent](/docs/telemetry/proxmox#ki-agent) | `oneuptime-proxmox-ai-agent` | `agents/ProxmoxAgent/docker-compose.yml` |
| VMware vCenter | [VMware-Agent](/docs/telemetry/vmware#ki-agent) | `oneuptime-vmware-ai-agent` | `agents/VMwareAgent/docker-compose.yml` |
| Ceph-Cluster | [Ceph-Agent](/docs/telemetry/ceph#ki-agent) | `oneuptime-ceph-ai-agent` | `agents/CephAgent/docker-compose.yml`, mit dem eigenen Ceph-Client des Agenten in `./ceph` |
| Datenbankserver | [Datenbank-Agent](/docs/telemetry/databases#ki-agent) | `oneuptime-database-ai-agent` | `agents/DatabaseAgent/docker-compose.yml` |
| OpenStack-Cloud | [OpenStack-Agent](/docs/telemetry/openstack#ki-agent) | `oneuptime-openstack-ai-agent` | `agents/OpenStackAgent/docker-compose.yml`, mit den Anmeldedaten in `clouds.yaml` |
| XCP-ng-Pool | [XCP-ng-Agent](/docs/telemetry/xcp-ng#ki-agent) | `oneuptime-xcp-ng-ai-agent` | `agents/XcpNgAgent/docker-compose.yml`, unter dem Profil `xcp-ng-ai-agent`, das `install.sh` einschaltet, wenn Sie ihm ein nur lesendes Xen-Orchestra-Token geben |

Ein Collector, der installiert wurde, bevor es den KI-Agenten gab, führt ihn noch nicht aus. Führen Sie sein `install.sh` erneut aus: Es startet jetzt auch den KI-Agenten (die Installer für Proxmox, VMware, Ceph, OpenStack, XCP-ng, Datenbanken und Docker Swarm laden die aktuelle `docker-compose.yml` herunter, die den KI-Agent-Dienst enthält; der XCP-ng-Installer startet ihn, sobald er ein nur lesendes Xen-Orchestra-Token hat). Wenn Sie die Dateien selbst verwalten, übernehmen Sie den Dienst aus der `docker-compose.yml` des Collectors in Ihre und führen Sie `docker compose up -d` aus. Die Seite des KI-Agenten der Ressource zeigt den genauen Dienst für diese Ressource, mit bereits eingetragenem Namen.

Ohne die Installer ist der Docker-KI-Agent ein einziges `docker run`:

```bash
docker run -d \
  --name oneuptime-docker-ai-agent \
  --user 0:0 \
  --restart unless-stopped \
  --read-only --tmpfs /tmp \
  -v /var/run/docker.sock:/var/run/docker.sock:ro \
  -e ONEUPTIME_URL="https://oneuptime.com" \
  -e ONEUPTIME_INGESTION_KEY="YOUR_INGESTION_KEY" \
  -e ONEUPTIME_AI_AGENT_RESOURCE_TYPE=docker \
  -e DOCKER_HOST_NAME="my-docker-host" \
  oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}
```

`DOCKER_HOST_NAME` muss der Name sein, den der Docker-Agent meldet. Die Installer für Docker und Podman nehmen `--no-ai-agent` (oder `ONEUPTIME_INSTALL_AI_AGENT=false`) an, um den KI-Agenten wegzulassen, ebenso der Docker-Swarm-Installer. Um einen Collector später ohne ihn zu betreiben, löschen Sie seinen KI-Agent-Dienst aus `docker-compose.yml` oder entfernen Sie seinen Container mit `docker rm -f`.

### Host-KI-Agent

Ein Linux-Host, der über den [Host-OpenTelemetry-Collector](/docs/telemetry/host-otel-collector) berichtet, hat keinen OneUptime-Container, neben dem der Agent laufen könnte, daher kommt der Host-KI-Agent mit einem eigenen Installer (`agents/HostAIAgent`):

```bash
curl -fsSL https://oneuptime.com/install/host-ai-agent -o install.sh
sudo bash install.sh
```

Jede OneUptime-Instanz stellt diesen Installer für ihr eigenes Release bereit: Laden Sie ihn bei einer selbst gehosteten Instanz von Ihrer URL statt von `https://oneuptime.com` herunter. Er wird zuerst als `install.sh` gespeichert, sodass Sie ihn lesen können, bevor Sie ihn ausführen.

Er fragt nach Ihrer OneUptime-URL, dem Telemetrie-Ingestion-Schlüssel des Projekts und dem Namen des Hosts, schreibt `/opt/oneuptime-host-ai-agent/.env` und `docker-compose.yml` und startet den Container `oneuptime-host-ai-agent`. Fügen Sie `--systemd` hinzu, um ihn stattdessen unter der systemd-Unit `oneuptime-host-ai-agent` auszuführen. Er braucht Docker (die System-Engine, nicht rootless Docker) mit dem Compose-Plugin; rootful Podman kann denselben Container ausführen.

Der Host-KI-Agent führt die **eigenen Programme des Hosts** aus: Jeder Befehl läuft als `nsenter --target 1 --mount --uts --ipc --net --pid -- PROGRAM ARGS`, das in die Namespaces des Init-Prozesses des Hosts wechselt. Das braucht `pid: host`, `privileged: true` und root – siehe [Der Docker-Socket und der Host-KI-Agent sind root auf dem Host](#der-docker-socket-und-der-host-ki-agent-sind-root-auf-dem-host). Lassen Sie `HOST_NAME` leer, um den Hostnamen des Hosts zu verwenden, den der Collector als `host.name` meldet, sofern Sie ihn nicht geändert haben; andernfalls setzen Sie ihn auf den Namen, der unter **Hosts** angezeigt wird.

### In einem Cloud-Konto

Ein AWS-Konto, ein Azure-Abonnement oder ein Google-Cloud-Projekt hat keinen Collector, neben dem ein Agent laufen könnte, und OneUptime liest es ohne einen (siehe [Cloud-Konten](#cloud-konten)). Sein Cloud-KI-Agent, der die Korrekturen vornimmt, läuft im Konto selbst und wird von der Seite des Kontos aus mit einem einzigen Befehl eingerichtet, ohne Compose-Datei und ohne `.env`:

1. Öffnen Sie unter Cloud → Konten das Konto und wählen Sie **KI Probleme beheben lassen** in der Karte **KI-Agent** seiner **Übersicht**.
2. Beantworten Sie die einzige Frage, **Wie weit darf die KI gehen?**: **Mich zuerst fragen**, die Voreinstellung, setzt **Korrekturen** auf **Genehmigung anfordern**, und **Sichere Korrekturen selbstständig anwenden** auf **Automatisch**. **Weitere Felder** enthält den Rest: welche Änderungen die KI vornehmen darf, die Ressourcen, die sie nie ändern darf, nur Ressourcen mit dem Tag `oneuptime-ai=allow` zu ändern, **Genehmigung umgehen**, das Lesen der Logs des Kontos und die Variablen des Agenten, um ihn anderswo auszuführen.
3. Führen Sie den angezeigten Befehl in der integrierten Shell der Cloud aus, angemeldet bei diesem Konto. Er schreibt die Rolle des Agenten aus den eingeschalteten Änderungen und startet den Agenten, der sich innerhalb weniger Minuten von selbst verbindet: Es gibt nichts zurückzukopieren. Verbindet er sich nicht, sagt sein Log, warum (siehe [Logs und Status](#logs-und-status)).

| Cloud | Ausführen in | Was der Befehl erstellt |
| -------------------- | ------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| AWS-Konto | AWS CloudShell | Ein CloudFormation-Stack, `oneuptime-ai-agent`, der einen ECS-Fargate-Task ausführt. Seine Task-Rolle darf nur die Schreibrolle `OneUptimeAiAgentWrite` übernehmen, die die Berechtigungen der eingeschalteten Änderungen enthält. Den Schlüssel, mit dem er sich verbindet, verwahrt Secrets Manager, und nur ECS liest ihn. |
| Azure-Abonnement | Azure Cloud Shell | Eine Container App, `oneuptime-ai-agent`, in der Ressourcengruppe `oneuptime-ai-agent`, deren eigene verwaltete Identität nur lesen darf. Jede Änderung läuft als eine zweite, benutzerzugewiesene verwaltete Identität, `oneuptime-ai-agent-write`, die eine benutzerdefinierte Rolle für das Abonnement mit den Berechtigungen der eingeschalteten Änderungen hat und nur der Container App des Agenten zugewiesen ist, sonst nichts: Der Agent fordert ihr Token für jede Änderung an. Den Schlüssel, mit dem er sich verbindet, verwahrt sie als Container-Apps-Secret. Unter **Weitere Felder** kann **Wo der Agent läuft** stattdessen eine kleine VM wählen, für ein Abonnement, das Container Apps nicht nutzen kann: `oneuptime-ai-agent`, Größe `Standard_B1s` mit Ubuntu, in einem eigenen Netzwerk, dessen Sicherheitsgruppe nichts hereinlässt. Ihre eigene Identität liest nur, die Schreibidentität ist nur ihr zugewiesen, und sie liest den Schlüssel bei jedem Start aus einem eigenen Key Vault, den nur diese Identität lesen darf. |
| Google-Cloud-Projekt | Google Cloud Shell | Eine Compute-Engine-VM, `oneuptime-ai-agent`, vom Typ `e2-micro` mit Container-Optimized OS, in einem eigenen Netzwerk ohne Firewallregel, sodass sich nichts mit ihr verbinden kann, die als Dienstkonto `oneuptime-ai-agent` läuft, das nur lesen darf. Jede Änderung läuft als ein zweites Dienstkonto, `oneuptime-ai-agent-write`, das eine benutzerdefinierte Rolle für das Projekt mit den Berechtigungen der eingeschalteten Änderungen hat, mit einem Token, das der Agent für genau diese eine Änderung anfordert und das 15 Minuten gilt. Den Schlüssel, mit dem er sich verbindet, verwahrt Secret Manager, und nur das eigene Dienstkonto des Agenten darf ihn lesen; wird der Befehl erneut ausgeführt, werden die älteren Versionen des Schlüssels vernichtet. Die VM liest ihn bei jedem Start und legt ihn nie auf ihrer Festplatte oder in ihren Metadaten ab. Unter **Weitere Felder** kann **Wo der Agent läuft** stattdessen einen Cloud-Run-Dienst mit dauerhaft zugewiesener CPU wählen, für ein Projekt, das keiner VM eine externe IP-Adresse erlaubt. |

Um den Agenten anderswo auszuführen, stellen Sie sein Image mit den Variablen unter **Weitere Felder** bereit und geben Sie ihm, was der Befehl ihm geben würde:

- **AWS:** eine Rolle, die nur die Schreibrolle `OneUptimeAiAgentWrite` übernehmen darf; diese vertraut ihr und hat die Berechtigungen der eingeschalteten Änderungen.
- **Azure:** eine eigene verwaltete Identität, die nur liest, und die Schreibidentität `oneuptime-ai-agent-write`, zugewiesen dort, wo er läuft.
- **Google Cloud:** ein Dienstkonto, das nur liest, mit der Rolle Service Account Token Creator (`roles/iam.serviceAccountTokenCreator`) auf dem Schreib-Dienstkonto `oneuptime-ai-agent-write`.

Der Befehl funktioniert nur in dem Konto, für das er geschrieben wurde: Bei AWS erstellt er nichts in einer Shell, die bei einem anderen Konto angemeldet ist, und die Befehle für Azure und Google Cloud nennen ihr Abonnement oder Projekt bei jedem Aufruf. Er setzt `ONEUPTIME_AI_INVESTIGATION=true`, `ONEUPTIME_AI_FIXES` nach Ihrer Antwort, `ONEUPTIME_AI_ALLOW_WRITES=true` und `ONEUPTIME_AI_CLOUD_ACCOUNT_ID` auf das Konto, für das er geschrieben wurde. Der Agent registriert sich als das Konto, in dem er laut seiner Cloud läuft, und fügt OneUptime nie eines hinzu: In einem anderen Konto gestartet als dem seines Befehls, wird er abgelehnt, und das Konto, für das er geschrieben wurde, sagt auf seiner Seite, warum; in einem Konto gestartet, das keine Verbindung des Projekts liest, wird er ebenfalls abgelehnt, und sein Log sagt es.

Der Befehl enthält einen Schlüssel, der nur für den Agenten dieses Kontos erstellt wurde, in `ONEUPTIME_AI_AGENT_KEY`, statt des Telemetrie-Ingestion-Schlüssels des Projekts: Er verbindet diesen Agenten und nichts anderes und sendet keine Telemetrie. Er gilt einen Tag lang, bis sich der Agent damit verbindet – öffnen Sie danach **KI Probleme beheben lassen** erneut, um einen neuen zu erhalten –, und sobald sich der Agent damit verbindet, funktioniert der Schlüssel, den er vorher hatte, nicht mehr. Nur wer den Agenten zurücksetzen und das Konto bearbeiten darf, erhält einen. Ein Agent, der vor diesen Schlüsseln eingerichtet wurde, verbindet sich weiter mit dem Ingestion-Schlüssel, bis sein Einrichtungsbefehl erneut ausgeführt wird; ab dann verbindet ihn der Ingestion-Schlüssel nicht mehr. Der **Feed** des Kontos zeigt, wann sich der Agent mit einem neuen Schlüssel verbindet und wer ihn erstellt hat, und hält einen Agenten fest, den OneUptime abgewiesen hat, mit dem Ort, an dem er nach eigener Angabe läuft. Wechselt ein Agent, der vor diesen Schlüsseln eingerichtet wurde, zu einem eigenen Schlüssel, nennt dieser Eintrag auch den Ingestion-Schlüssel, mit dem er sich verbunden hat: Er sendet weiter Telemetrie für das ganze Projekt, löschen Sie ihn also, wenn Sie ihn nur für den Agenten erstellt haben.

**Jedes Konto einer AWS Organization.** Bei einem AWS-Konto, das eine Verbindung gefunden hat, die eine AWS Organization liest, fragt **KI Probleme beheben lassen** zusätzlich **Welche Konten?** **Jedes Konto der Organisation** schreibt einen Befehl für AWS CloudShell im Verwaltungskonto der Organisation. Ein CloudFormation-StackSet, `oneuptime-ai-agent`, richtet in jedem Mitgliedskonto denselben Agenten ein, mit denselben Rollen und damit denselben minimalen Rechten, in einem kleinen eigenen Netzwerk, das nichts hereinlässt, da ein Mitgliedskonto oft keine Standard-VPC hat. Das Verwaltungskonto, in das StackSets nie bereitstellt, erhält einen eigenen Stack `oneuptime-ai-agent`. Jeder Agent verbindet sich weiterhin mit dem Schlüssel seines eigenen Kontos: Der Dialog erstellt einen für jedes Konto, das Sie bearbeiten dürfen, und nennt die ausgelassenen, der Stack jedes Mitgliedskontos enthält seinen eigenen Schlüssel als Parameter, und ein Agent, der in einem anderen Konto als dem seines Schlüssels läuft, wird abgewiesen. Jeder Agent läuft in US East (N. Virginia), `us-east-1` (in AWS GovCloud und China in der eigenen Region von CloudShell), sodass ein erneuter Aufruf des Befehls aus jeder Region dasselbe StackSet aktualisiert. Der Dialog listet jedes Konto mit dem Zustand seines Agenten auf: **Verbunden**, **Offline** oder **Wartet**, und `aws cloudformation list-stack-instances` zeigt den Stack jedes Mitgliedskontos. Ein Konto, das der Organisation später beitritt, hat noch keinen Schlüssel: Führen Sie den Befehl erneut aus, sobald OneUptime es liest. Um die Agenten zu entfernen, löschen Sie die Stacks des StackSets mit `aws cloudformation delete-stack-instances --no-retain-stacks`, dann das StackSet und den Stack des Verwaltungskontos.

Um etwas zu ändern, führen Sie den Befehl erneut aus: Öffnen Sie **KI Probleme beheben lassen** noch einmal, oder wählen Sie **Ändern** auf der Seite **KI-Agent** des Kontos, und führen Sie den Befehl aus, den sie schreibt. Die Rolle enthält immer nur die eingeschalteten Änderungen. Der Bereich **KI** eines Cloud-Kontos hat zwei Seiten, **Aktivität** und **KI-Agent**, und was der Agent kostet, steht unter [Ein Cloud-Konto verbinden](/docs/telemetry/cloud-accounts#ki-probleme-beheben-lassen). Unter **Aktivität** hält der **Feed** des Kontos fest, wann sich der Agent verbunden hat oder zurückgesetzt wurde, und jede Änderung daran, was OneUptime AI dort tun darf, mit dem, der sie vorgenommen hat.

### Mit OneUptime verbinden

Der Agent registriert sich mit **derselben Identität, die der Collector meldet** – `DOCKER_HOST_NAME`, `PROXMOX_CLUSTER_NAME`, `CEPH_CLUSTER_NAME`, `OPENSTACK_CLOUD_NAME`, … (`ONEUPTIME_AI_AGENT_RESOURCE_NAME` überschreibt sie) –, sodass er genau die Ressource bedient, die die Telemetrie des Collectors angelegt hat. Hat OneUptime noch keine Ressource dieses Namens, legt die Registrierung sie an, daher ergibt ein Name, der von dem des Collectors abweicht, eine zweite, leere Ressource statt eines Fehlers. Eine Datenbank registriert sich über `DATABASE_SERVER_ID`, wenn es gesetzt ist, sonst über ihre Engine, Adresse und ihren Port; eine `DATABASE_SERVER_ID`, die keine Datenbank dieses Projekts ist, wird abgelehnt. Ein XCP-ng-Pool registriert sich über seine XAPI-UUID `XCP_NG_POOL_ID`, die Identität, die seine Telemetrie trägt, oder, wenn diese leer ist, über den einen Pool, den sein Lese-Token sehen kann; eine Identität, die keine UUID ist, wird abgelehnt, und ein Token, das mehrere Pools sieht, braucht `XCP_NG_POOL_ID`.

Verwendet der Collector noch seinen Standardnamen (`docker-host`, `podman-host`, `docker-swarm`, `proxmox-cluster`, `vmware-vcenter`, `ceph`, `openstack`), meldet jede mit diesem Standard installierte Ressource in dieselbe Ressource in OneUptime, und Befehle dafür könnten jede von ihnen erreichen. Der Agent warnt in seinem Log davor; geben Sie jeder Ressource einen eindeutigen Namen, am Collector wie am Agenten.

Er authentifiziert sich mit dem ersten gesetzten von `ONEUPTIME_AI_AGENT_KEY`, `ONEUPTIME_INGESTION_KEY`, `ONEUPTIME_API_KEY`, `ONEUPTIME_TELEMETRY_INGESTION_KEY` und `ONEUPTIME_SERVICE_TOKEN` – dem eigenen Schlüssel eines Cloud-KI-Agenten, den sein Einrichtungsbefehl setzt, sonst dem Telemetrie-Ingestion-Schlüssel des Projekts, den die Collectors bereits setzen – und erhält einen eigenen Schlüssel. Alle seine Aufrufe sind HTTPS-`POST`s an `<ONEUPTIME_URL>/resource-ai-agent-ingest/…`: Er registriert sich einmal beim Start, sendet alle 30 Sekunden einen Heartbeat (er gilt bis 5 Minuten nach dem letzten als online), fragt nach Arbeit und wartet darauf (OneUptime hält jede Anfrage bis zu 25 Sekunden offen und antwortet, sobald ein Befehl für den Agenten eingereiht wird, sodass ein untätiger Agent etwa zweimal pro Minute fragt; hinter einem Proxy, der Anfragen früher schließt, wartet der Agent kürzer oder fragt alle 3 Sekunden) und meldet sich ab, wenn er stoppt. Ein zweiter Agent mit derselben Identität wird abgelehnt, solange der erste online ist: Ein Container, der sauber stoppt, meldet sich ab, sodass sein Ersatz sofort zugelassen wird, und nach einem Absturz oder einem Kill übernimmt der Ersatz, sobald der alte nach der ersten Ablehnung 40 Sekunden lang nichts gesendet hat. Wird er nach 10 Minuten immer noch abgelehnt, verwendet ein anderer laufender Agent dieselbe Identität: Der Agent protokolliert einen Fehler, der das sagt, und fragt nur noch alle 5 Minuten an, bis Sie jeder Ressource einen eigenen Namen geben oder den anderen Agenten stoppen. Ein Projekt fasst höchstens 250 Ressourcen-KI-Agenten, und höchstens 30 neue registrieren sich pro Stunde. Sind die 250 erreicht, werden Agenten, von denen seit 7 Tagen nichts kam, entfernt, um Platz für einen neuen zu schaffen (die Ressource behält ihre KI-Einstellungen, und ein solcher Agent, der zurückkommt, registriert sich einfach erneut).

**Untersuchung** ist für jede Ressource von Anfang an eingeschaltet, sodass OneUptime AI mit dem Agenten untersucht, sobald er sich verbindet. Darüber hinaus ist, was die KI auf der Ressource tun darf, eine Einstellung des Agenten selbst (siehe [Was die KI tun darf, vom Agenten festgelegt](#was-die-ki-tun-darf-vom-agenten-festgelegt)). Ein Agent, der keine der beiden Einstellungen nennt, verwendet seine Standardwerte: Er schaltet die **Untersuchung** für seine Ressource ein und setzt, wenn er Schreibvorgänge erlaubt (`ONEUPTIME_AI_ALLOW_WRITES=true`), **Korrekturen** auf **Genehmigung anfordern**, sonst auf **Aus**. Seine Standardwerte gelten nur für eine Ressource, deren KI-Einstellungen niemand auf der Seite des KI-Agenten gewählt hat: Dort gespeicherte Einstellungen bleiben, wie sie sind, bis die Konfiguration des Agenten sie nennt, sodass eine Ressource, deren Schalter **Untersuchen** jemand ausgeschaltet hat, aus bleibt. Ein Agent, der älter ist als diese Einstellungen, meldet keine von beiden, und die Seite des KI-Agenten legt sie fest, wie bisher.

**Agent zurücksetzen** im selben Menü **⋯** auf der Seite des KI-Agenten lässt OneUptime den Schlüssel des Agenten vergessen, sobald Sie es bestätigen; wer ihn auch immer hatte, ist ausgesperrt, und der echte Agent registriert sich innerhalb weniger Minuten erneut. Der Agent braucht einen OneUptime-Server derselben Version wie sein Image oder neuer.

Ein Cloud-KI-Agent registriert sich nicht von selbst neu: **Agent zurücksetzen** im Menü **⋯** widerruft auch den Schlüssel, den sein Einrichtungsbefehl enthält, sodass er getrennt bleibt, bis Sie diesen Befehl erneut ausführen. **Ändern** auf der Seite **KI-Agent** des Kontos zeigt ihn an, mit einem neuen Schlüssel.

### Was die KI tun darf, vom Agenten festgelegt

Untersuchung und Korrekturen werden dort festgelegt, wo der Agent läuft – in der `.env`, die er mit dem Collector teilt, oder in der Umgebung seines Containers –, und OneUptime folgt ihnen:

| Variable | Standard | Was sie bewirkt |
| ---------------------------- | ------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `ONEUPTIME_AI_INVESTIGATION` | leer | `true` lässt die KI beim Untersuchen die unten aufgeführten nur lesenden Befehle ausführen; `false` beschränkt sie auf die Daten, die OneUptime bereits hat. Leer: ein. |
| `ONEUPTIME_AI_FIXES` | leer | Wie die KI eine Korrektur anwenden darf: `off`, `ask-for-approval`, `automatic` oder `bypass-approval` (siehe [Korrekturmodi](#korrekturmodi)). Jeder Modus außer `off` braucht zusätzlich `ONEUPTIME_AI_ALLOW_WRITES=true`, und `off` hält den Agenten auch damit nur lesend. Leer: `ask-for-approval`, wenn der Agent Schreibvorgänge erlaubt, sonst `off`. |

Zum Beispiel, um die KI Korrekturen anwenden zu lassen, von denen ein Mensch jede einzelne genehmigt:

```bash
ONEUPTIME_AI_INVESTIGATION=true
ONEUPTIME_AI_FIXES=ask-for-approval
ONEUPTIME_AI_ALLOW_WRITES=true
```

Starten Sie den Agenten dann neu (`docker compose up -d`, oder führen Sie bei einem Docker- oder Podman-Host das `install.sh` des Collectors mit gesetzten Werten erneut aus). Der Agent meldet beide bei der Registrierung und mit jedem Heartbeat, und OneUptime wendet sie sofort auf die Ressource an. Die Seite des KI-Agenten der Ressource zeigt sie dann nur lesend: **Ändern** zeigt diese Zeilen für die gewählte Option, statt etwas zu speichern, und OneUptime lehnt eine Änderung an anderer Stelle ab – über die API, Terraform, einen Master-Admin –, solange der Agent sie festlegt. Die Befehls-Zulassungsliste bleibt auf der Seite. Ein Wert, den der Agent nicht lesen kann, lässt diese Einstellung aus, und der Agent protokolliert, welche.

## Was eine Untersuchung ausführen darf

Eine Untersuchung führt immer nur Befehle der Stufe **Read** aus: Sie betrachten die Ressource und ändern nichts. OneUptime AI sieht die mit dem Vorfall oder der Warnung verknüpften Ressourcen (über ihre Monitore und Telemetrie, höchstens 10 pro Signal), deren KI-Agent verbunden ist (ein Cloud-Konto braucht keinen) und deren Schalter **Untersuchen** eingeschaltet ist, und führt so viele Befehle aus, wie die Untersuchung braucht, jeden zitiert wie jeden anderen Beleg. Jeder Befehl ist ein Programm mit seinen Argumenten – nie über eine Shell, daher werden Pipes, Umleitungen, `;`, `&&`, `$(…)` und `sudo` mit einer Meldung abgelehnt, die das sagt. Ein Befehl bekommt standardmäßig 30 Sekunden und höchstens 2 Minuten, und seine Ausgabe ist auf dem Agenten auf 1024 KB begrenzt. Von dieser Ausgabe wird vor OneUptime AI nichts abgeschnitten: Eine lange Ausgabe wird seitenweise gezeigt – die ersten 40.000 Zeichen, dann der Rest auf Anfrage. Holt ein Agent einen Befehl nicht ab, schickt OneUptime AI dieser Ressource für den Rest der Untersuchung keine Befehle mehr.

Was jede Art von Ressource lesen darf, steht unten. Es ist dieselbe Liste, die die KI selbst bekommt; alles, was nicht darauf steht, wird abgelehnt.

### Docker- und Podman-Hosts

- Container: `docker ps -a` (auch `-q`, `-n`, `-l`, `-s`, `--no-trunc`, `--filter`, `--format json`), `docker container inspect web`, `docker inspect --type container web`, `docker top web`, `docker port web`, `docker diff web`. Umgebungswerte in der Inspect-Ausgabe kommen maskiert zurück.
- Logs und Aktivität: `docker logs --tail 200 web` oder `docker logs --since 30m web` – ein `--tail` von höchstens 2000 oder ein `--since` ist Pflicht (ohne `--tail` muss `--since` eine Dauer von höchstens 24h sein), und `-f` ist nie erlaubt; `docker stats --no-stream`; `docker events --since 30m --until 0s` (beide Grenzen Pflicht, `--until` als Dauer, sodass sich das Fenster immer in der Vergangenheit schließt).
- Die Engine: `docker info`, `docker version`, `docker system df` (`-v` nur als Tabelle: `-v --format json` gibt die Befehlszeile jedes Build-Schritts aus), `docker images`, `docker image inspect nginx:1.27`, `docker network ls`, `docker network inspect bridge`, `docker volume ls`, `docker volume inspect data`.
- Nur `--format json` (oder `table` für Listen), nie ein Go-Template, und keines der globalen Flags von docker (`-H`, `--context`, `--config`, …): Sie würden die CLI auf eine andere Engine richten.

Ein Podman-Host führt dieselbe `docker`-CLI und dieselbe Richtlinie aus, über die Docker-kompatible API von Podman.

### Docker-Swarm-Cluster

- Knoten: `docker node ls`, `docker node ps node-1`, `docker node inspect node-1 --pretty`.
- Dienste: `docker service ls`, `docker service ps web --no-trunc`, `docker service inspect web --pretty` (Umgebungswerte kommen maskiert zurück), `docker service logs --tail 200 web` (ein `--tail` von höchstens 2000 oder ein `--since` ist Pflicht – allein eine Dauer von höchstens 24h –, nie `-f`).
- Stacks: `docker stack ls`, `docker stack ps shop`, `docker stack services shop`.
- Die eigene Engine des Managers: `docker ps -a`, `docker container inspect web`, `docker logs --tail 200 web`, `docker stats --no-stream`, `docker info`, `docker version`, `docker network ls` und die übrigen Lesebefehle eines Docker-Hosts.

### Proxmox-Cluster

Im Agenten gibt es kein `pvesh`. Ein Befehl wird in der Grammatik von `pvesh` geschrieben – `get` (oder `ls`) und ein API-Pfad, Optionen als `--name value` –, und der Agent macht daraus genau ein `GET` an die Proxmox-VE-API mit seinem eigenen Token. `--output-format json|json-pretty|text` wählt die Ausgabe; Query-Strings werden nicht akzeptiert, und ein Schreibvorgang muss seinen Knoten nennen (nie `localhost`).

- Der Cluster: `pvesh get /version`, `pvesh get /cluster/status`, `pvesh get /cluster/resources --type vm`, `pvesh get /cluster/ha/status/current`, `pvesh get /cluster/log --max 50`, `pvesh get /cluster/tasks`, `pvesh get /nodes` sowie die Listen für Replikation, Backups, Pools und Storage.
- Ein Knoten: `pvesh get /nodes/pve1/status`, `pvesh get /nodes/pve1/services`, `pvesh get /nodes/pve1/storage`, `pvesh get /nodes/pve1/disks/list`, `pvesh get /nodes/pve1/rrddata --timeframe hour`, dazu sein Netzwerk, seine Replikation, APT-Updates und sein Ceph-Status.
- Tasks und Logs: `pvesh get /nodes/pve1/tasks --errors 1 --limit 20`, Status und Log eines Tasks, `pvesh get /nodes/pve1/syslog --limit 200`, `pvesh get /nodes/pve1/journal --lastentries 200`.
- Gäste (`qemu` für VMs, `lxc` für Container): `pvesh get /nodes/pve1/qemu`, `pvesh get /nodes/pve1/lxc`, `pvesh get /nodes/pve1/qemu/101/status/current`, `pvesh get /nodes/pve1/qemu/101/config` (Geheimnisse wie cloud-init-Passwörter kommen maskiert zurück), ausstehende Änderungen, Snapshots, `pvesh get /nodes/pve1/qemu/101/rrddata --timeframe hour` sowie Informationen des QEMU-Gast-Agenten wie `pvesh get /nodes/pve1/qemu/101/agent/get-fsinfo`.
- Nie: alles unter `/access` (Benutzer, API-Tokens, ACLs), Konsolen (`vncproxy`, `termproxy`, `spiceproxy`), der QEMU-Monitor, exec- und Dateiaufrufe des Gast-Agenten.

### VMware vCenter

Zuerst kommt der Befehl, dann seine Flags, dann Namen oder Inventarpfade (govc ignoriert Flags, die nach einem Argument stehen); `-dc DATACENTER` wählt ein Rechenzentrum.

- `govc about`, `govc datacenter.info`, `govc ls /DC/vm`, `govc find . -type m -runtime.powerState poweredOff` – Version und Inventar des vCenter (`find` filtert nur nach Namen, Typen, Zustand und Laufzeiteigenschaften; `ls -json` wird abgelehnt, weil es jede Eigenschaft jedes aufgelisteten Objekts lädt).
- `govc vm.info web-01`, `govc host.info esx-01`, `govc datastore.info datastore1`, `govc pool.info /DC/host/cluster1/Resources` – Betriebszustand, Host, Gastbetriebssystem, IP-Adresse, VMware Tools, Kapazität. `vm.info` ist nur Text: `-json` und `-e` werden abgelehnt, weil sie die `extraConfig` der VM ausgeben, in der cloud-init-Daten und Passwörter liegen.
- `govc events -n 50 /DC/vm/web-01`, `govc tasks -n 50` – jüngste Ereignisse und Tasks (höchstens 500, nie `-f`).
- `govc metric.sample -n 12 /DC/vm/web-01 cpu.usage.average`, `govc metric.ls /DC/vm/web-01`, `govc object.collect -s /DC/vm/web-01 runtime.powerState` (nur Laufzeit- und Zustandseigenschaften), `govc host.service.ls -host esx-01`, `govc host.date.info -host esx-01`, `govc tags.ls`.
- Nie: die Flags für Verbindung, Anmeldedaten, TLS und Debugging (`-u`, `-k`, `-cert`, `-debug`, `-dump`, …), Gastoperationen (`guest.*`), Dateizugriff auf Datastores, `esxcli`, `env` und jeder nicht aufgeführte Befehl.

### OpenStack-Clouds

Im Agenten gibt es kein `openstack`-Binary und keine Shell. Ein Befehl wird in der Grammatik von `openstack` geschrieben – die Wörter des Befehls, dann IDs, dann Optionen als `--name value` – und der Agent macht daraus genau einen `GET` an den Dienst, der ihn beantwortet (Nova, Neutron, Cinder, Glance, Placement oder Keystone), mit seinen eigenen Anmeldedaten. `-f table|json` wählt die Ausgabe und `--os-region-name REGION` eine andere Region. `--name=value` wird abgelehnt, ebenso `-c`. Eine ID muss eine ID sein: Eine Liste gibt sie aus, und ein Name wird nie nachgeschlagen.

- Instanzen: `openstack server list --all-projects --limit 50 --host compute-01`, eingegrenzt mit `--status`, `--name`, `--project`, `--availability-zone` und `--changes-since`; `openstack server show 358ee736-ba74-40ba-a0f6-0a1f8d6c2b11` und `openstack server event list 358ee736-ba74-40ba-a0f6-0a1f8d6c2b11`, was die Anfrage (`req-...`) hinter allem nennt, was mit einer Instanz geschah, sowie `server event show` mit der ID dieser Anfrage.
- Compute und Kapazität: `openstack compute service list`, `openstack hypervisor list`, `openstack aggregate list`, `openstack availability zone list`, `openstack flavor list`, `openstack resource provider list` sowie `hypervisor show`, `resource provider show`, `resource provider usage show` und `resource provider inventory list` mit einer ID.
- Netzwerk: `openstack network agent list`, `openstack network list`, `openstack subnet list`, `openstack router list`, `openstack floating ip list`, `openstack ip availability list` und `show` mit einer ID für jeden außer dem letzten; `port show` mit einer ID und `openstack port list --limit 50 --host compute-01` mit einem von `--server`, `--network`, `--router`, `--device-id`, `--host` oder `--project`.
- Speicher und Images: `openstack volume service list`, `openstack volume backend pool list`, `openstack volume list --all-projects --limit 50`, `openstack volume snapshot list --all-projects --limit 50`, `openstack volume backup list --all-projects --limit 50`, `openstack image list` sowie `volume show` und `image show` mit einer ID.
- Was eine Cloud nicht ausführen muss, sofern ihr Katalog es nennt: `openstack share list --all-projects --limit 50`, `openstack share service list` und `openstack share pool list` für Manila; `openstack zone list --all-projects --limit 50` und `openstack recordset list f5201d9a-2f25-4b1c-a253-405f7f357742 --all-projects` für die Recordsets einer Zone in Designate; `openstack container list` für Swift, das nur das eigene Projekt dieser Anmeldedaten umfasst; `openstack database instance list` für Trove, die Instanzen aller Projekte, was nur ein Admin darf; und `openstack metric status` für den Rückstand und die Prozessoren von Gnocchi.
- Die Form der Cloud: `openstack endpoint list`, `openstack service list`, `openstack region list`, `openstack project list`, `openstack domain list` und `project show` mit einer ID.
- Eine Liste über Mandanten hinweg muss `--limit N` angeben, bis zu 200, und wird mit `--marker ID` fortgesetzt. Jede andere Liste hört nach 100 Zeilen auf, sofern nichts anderes dasteht, und sagt, wenn es mehr gibt. Der Agent folgt nie von sich aus einem `next`-Link.
- Nie: alles, was die Cloud ändert – das tut nur [eine Korrektur](#korrekturen-auf-openstack-clouds) –, die Benutzer, Anmeldedaten, Rollenzuweisungen und Tokens von Keystone, Konsolen und Konsolenprotokolle, die Secrets von Barbican, `--os-cloud` und jede andere Anmelde- oder Endpoint-Option.

Die `user_data` einer Instanz, ihr Admin-Passwort, die `direct_url` eines Images, das `provider_auth` eines Volumes und alles andere, was als geheim markiert ist, werden maskiert, bevor die Ausgabe das Modell oder ein Log erreicht.

Ein gestopptes `nova-compute` lässt seine Instanzen weiter als `ACTIVE` erscheinen, daher richtet sich eine Untersuchung nach dem `state` des Dienstes (`down`) und dem `host_status` der Instanzen (`UNKNOWN`).

Eine Untersuchung beginnt nicht bei null. Bei einem Vorfall oder einer Warnung, die mit einer Cloud verknüpft ist, erfährt OneUptime AI, was die Seite der Cloud unter **Erfordert Aufmerksamkeit** nennt: die Dienste, die ausgefallen sind, und die Hosts, Instanzen, Volumes und Pools in Schwierigkeiten. Nennt die Serie des Vorfalls einen Teil, erfährt sie auch, was dieser Teil mit sich reißt (seinen Wirkungsradius: Instanzen, Projekte, Kubernetes-Knoten und Hosts), welche Attribute seine Logs herausgreifen und was sich zu dieser Zeit an der Cloud geändert hat.

Von dort folgt sie einer Anfrage. `server event list` gibt die Anfrage-ID jeder Aktion aus, und `search_logs` nimmt diese ID als Attribut (`openstack.request_root_id`), um zu lesen, was jeder Dienst darüber geschrieben hat. Der Bericht belegt jeden ausgeführten Befehl mit seiner Ausgabe, wie bei `kubectl`. Die Logs brauchen das Profil [Dienst-Logs](/docs/telemetry/openstack#dienstprotokolle) und die Änderungen brauchen [Lebenszyklus-Ereignisse](/docs/telemetry/openstack#lebenszyklusereignisse): Ohne sie kommen diese Lesezugriffe leer zurück.

### XCP-ng-Pools

Im Agenten gibt es kein `xo-cli`-Binary und keine Shell. Ein Befehl wird in der REST-Grammatik von xo-cli (xo-cli 0.32) geschrieben: `rest get`, ein Pfad der REST-API von Xen Orchestra, dann Optionen als `name=value`. Der Agent macht daraus genau einen `GET` an `/rest/v0` (Xen Orchestra 6.9 oder neuer), mit einem Token eines Xen-Orchestra-Benutzers, der eine Kopie der integrierten Rolle **Read only** hat. Bevor er irgendetwas ausführt, und danach alle 5 Minuten erneut, fragt er Xen Orchestra, wem dieses Token gehört und was dieser Benutzer darf: Das Token eines Administrators oder eines Benutzers, dessen Rollen irgendeine Änderung erlauben, führt nichts aus. Eine Liste der Objekte des Pools wird auf diesen Pool gefiltert, und ein Objekt eines anderen Pools wird nie ausgegeben. `fields=` wählt die Eigenschaften, `filter=` grenzt eine Liste in der eigenen Filtergrammatik von Xen Orchestra ein, und `limit=` begrenzt sie.

- Der Pool und seine Hosts: `xo-cli rest get pools`, `xo-cli rest get pools/b7569d99-30f8-178a-7d94-801de3e29b5b`, `xo-cli rest get hosts fields=name_label,power_state,enabled,version`, `xo-cli rest get hosts/a1b2c3d4-0000-4e5f-8a9b-0c1d2e3f4a5b/missing_patches` und `xo-cli rest get hosts/a1b2c3d4-0000-4e5f-8a9b-0c1d2e3f4a5b/stats granularity=minutes`.
- VMs: `xo-cli rest get vms fields=name_label,power_state filter=power_state:Halted`, `xo-cli rest get vms/613f541c-4bed-fc77-7ca8-2db6b68f079c`, `xo-cli rest get vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/stats granularity=seconds`, `xo-cli rest get vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/vdis` sowie ihre Snapshots (`xo-cli rest get vm-snapshots`) und Vorlagen.
- Speicher: `xo-cli rest get srs fields=name_label,SR_type,physical_usage,size`, `xo-cli rest get pbds fields=attached,host,SR filter=!attached?`, der die PBDs eines Speicher-Repositorys auflistet, die nicht eingehängt wurden, `xo-cli rest get vdis` und `xo-cli rest get vbds`.
- Was schiefging: `xo-cli rest get alarms`, `xo-cli rest get messages fields=name,body,time limit=50`, `xo-cli rest get tasks filter=status:failure` sowie die eigenen Alarme, Meldungen und Tasks eines Objekts (`xo-cli rest get vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/alarms`).
- Backups: `xo-cli rest get backup-jobs`, `xo-cli rest get backup-logs filter=status:failure limit=20`, `xo-cli rest get restore-logs` und `xo-cli rest get schedules`.
- Netzwerke: `xo-cli rest get networks`, `xo-cli rest get pifs` und `xo-cli rest get vifs`.
- Nie: die Benutzer, Gruppen, Rollen und Rechte von Xen Orchestra, seine Server, Plugins, Proxys, Remotes und Backup-Repositorys, ein Download (der Export einer VM, die Logs eines Hosts), ein Query-String oder ein `filter` auf einer Eigenschaft, die Secrets oder Freitext enthält (`other_config`, `xenStoreData`, `device_config`, alles, was wie ein Passwort, Token oder Schlüssel heißt), sodass ein Filter ein Secret nie Antwort für Antwort auslesen kann, und die eigenen Optionen von xo-cli (`--url`, `--allowUnauthorized`, …).

Antworten kommen als eingerücktes JSON zurück, immer ganze Einträge. Die cloud-init-Daten einer VM, das `device_config`-Passwort eines PBD, das Passwort eines Backup-Remotes in einer URL, Pre-Shared Keys und bloße Xen-Orchestra-Tokens werden maskiert, bevor die Ausgabe das Modell oder ein Log erreicht.

### Ceph-Cluster

- Der Cluster: `ceph status` (oder `ceph -s`), `ceph health detail`, `ceph df detail`, `ceph versions`, `ceph progress`, `ceph quorum_status`, `ceph log last 100`.
- Die OSDs: `ceph osd tree`, `ceph osd df`, `ceph osd perf`, `ceph osd stat`, `ceph osd dump`, `ceph osd blocked-by`, `ceph osd find 3`, `ceph osd metadata 3`, `ceph osd ok-to-stop 3`, `ceph osd safe-to-destroy 3`.
- Pools und Placement Groups: `ceph osd pool ls detail`, `ceph osd pool stats`, `ceph osd pool get rbd size`, `ceph pg stat`, `ceph pg dump_stuck`, `ceph pg 1.2f query`, `ceph pg ls-by-osd 3`.
- Daemons, Abstürze und cephadm: `ceph mon stat`, `ceph mgr services`, `ceph mgr module ls`, `ceph fs status`, `ceph mds stat`, `ceph balancer status`, `ceph crash ls`, `ceph crash stat`, `ceph orch ps`, `ceph orch ls`, `ceph orch host ls`, `ceph orch device ls`.
- Fügen Sie `--format json` (oder `-f json`, `json-pretty`, `plain`) für strukturierte Ausgabe hinzu. Keine andere Option wird akzeptiert – nie `-c`, `--keyring`, `--id`, `--admin-daemon`, `-i`, `-o` oder `-w` –, und `auth`, `config-key`, `config`, `tell` und `daemon` laufen nie.

### Datenbankserver

`db` ist kein Programm: Es benennt eine Operation aus einem festen Diagnosekatalog, die der Agent über den eigenen Treiber der Datenbank in einer nur lesenden Sitzung ausführt, mit einem Zeitlimit für jede Anweisung. OneUptime AI schreibt nie SQL, einen Redis-Befehl oder MongoDB-Shell-Code. Flags gibt es nur in Langform (`--limit 20` oder `--limit=20`).

- `db ping`, `db version` – ob der Server antwortet, seine Version und Laufzeit.
- `db sessions --limit 20` (auch `--state active`, `--user`, `--database`; `db current-ops` ist dasselbe) – die Sitzungen und was jede ausführt.
- `db long-queries --min-seconds 30`, `db blocking`, `db locks` – langsame Anweisungen und wer auf eine Sperre wartet und wer sie hält.
- `db replication`, `db connections`, `db database-sizes`, `db table-sizes --limit 20`, `db top-statements --limit 10` – Replikationsverzögerung, Verbindungen im Verhältnis zum Limit, wohin Speicherplatz und Zeit gehen.
- `db settings work_mem` (oder jede Einstellung) – nie eine Einstellung mit Anmeldedaten wie `requirepass`.
- Berichte der Engine: `db slowlog`, `db info memory`, `db innodb-status`, `db memory`, `db keyspace`.

Abfragetext in der Ausgabe wird normalisiert – jedes String- und Zahlenliteral wird zu `?` –, sodass die Daten Ihrer Kunden in einer Anweisung OneUptime nie erreichen.

### Hosts

- Dienste: `systemctl status nginx --no-pager -n 50`, `systemctl is-active nginx`, `systemctl list-units --failed --no-pager`, `systemctl list-timers --all`, `systemctl show nginx -p ActiveState,SubState,Result,NRestarts` (`-p` ist Pflicht, und nur Eigenschaften des Unit-Zustands sind erlaubt – nie `Environment` und nie eine Unit-Datei).
- Logs: `journalctl -u nginx -n 200 --no-pager` – jedes Lesen braucht `-n` (höchstens 2000) oder `--since`, nie `-f`; außerdem `-p err`, `-k`, `-b`, `--until`, `-g`, `-t`, `-o short-iso|json`; `journalctl --list-boots`, `journalctl --disk-usage`.
- Ressourcen: `uptime`, `free -m`, `df -h`, `df -i`, `lsblk -f`, `uname -a`, `hostnamectl`, `timedatectl`, `dmesg -T --level=err,warn`.
- Prozesse: `ps aux --sort=-%cpu`, `top -b -n 1 -o %MEM`. Passwörter in Befehlszeilen kommen maskiert zurück.
- Netzwerk: `ss -tulpn`, `ss -s`, `ip -br addr`, `ip route`, `ip route get 1.1.1.1`.
- Kernel-Zähler: `cat /proc/loadavg`, `cat /proc/meminfo`, `cat /proc/pressure/memory`, `cat /etc/os-release` – `cat` liest nur eine kurze Liste von `/proc`-Dateien und `/etc/os-release`, sonst nichts.
- Ein Programm pro Befehl, ohne Pfad benannt: nie eine Shell, `sudo` oder ein anderes Programm.

### Cloud-Konten

OneUptime liest ein AWS-Konto, ein Azure-Abonnement oder ein Google-Cloud-Projekt selbst, live, über die nur lesende Verbindung des Kontos (siehe [Ein Cloud-Konto verbinden](/docs/telemetry/cloud-accounts)): Diese Lesevorgänge laufen auf OneUptime und brauchen keinen Agenten, daher liest eine Untersuchung ein verknüpftes Konto, ob darin ein Cloud-KI-Agent läuft oder nicht. Ein Befehl ist `cloud`, eine Operation aus einem festen Katalog und die ID einer Ressource, genau so, wie das Inventar des Kontos sie auflistet: ein ARN wie `arn:aws:ecs:us-east-1:123456789012:service/prod/web`, eine Azure-Ressourcen-ID wie `/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/prod/providers/Microsoft.Web/sites/web` oder ein vollständiger Google-Cloud-Ressourcenname wie `//run.googleapis.com/projects/my-project/locations/us-central1/services/web`. Es gibt nie einen `aws`-, `az`- oder `gcloud`-Befehl, und Flags gibt es nur in Langform, jedes nur einmal.

- `cloud describe RESOURCE` – die Live-Einstellungen und der Live-Status der Ressource. Bei AWS wird eine Ressource, die kein ECS-Dienst, keine EC2-Instanz, keine RDS-Instanz, kein Aurora-Cluster, keine Auto-Scaling-Gruppe, keine Lambda-Funktion, kein Lambda-Alias, keine SQS-Warteschlange, keine Zielgruppe und kein Load Balancer ist, aus der Kopie von OneUptime vom letzten Lesen des Kontos gelesen und als NOT LIVE markiert.
- `cloud recent-events RESOURCE [--hours N] [--limit N]` – was die Plattform zuletzt mit der Ressource gemacht hat: Deployments und Dienstereignisse, RDS-Ereignisse, Skalierungsaktivitäten, Ressourcenintegrität und Einträge des Aktivitätsprotokolls (`--hours` standardmäßig 6, bis zu 72).
- `cloud target-health RESOURCE` – nur AWS: welche Backends eine Zielgruppe oder ein Load Balancer als fehlerfrei zählt und warum die anderen es nicht sind.
- `cloud quota-usage RESOURCE [--limit N]` – die Nutzung des Kontos gemessen an seinen Limits für den Dienst der Ressource, in der Region der Ressource.
- `cloud read-logs RESOURCE [--filter TEXT] [--minutes N] [--limit N]` – die Logzeilen der Ressource, die neuesten zuerst, und nur die, die `--filter` enthalten, wenn es angegeben ist (`--minutes` standardmäßig 60, bis zu 1440). Logzeilen können Kundendaten enthalten, daher ist dieses Lesen aus, bis jemand **KI bei Untersuchungen die Protokolle dieses Kontos lesen lassen** einschaltet, unter **Weitere Felder** in **KI Probleme beheben lassen**; das wird sofort gespeichert, ohne dass ein Befehl ausgeführt werden muss.
- `cloud whoami` – ein Lesen, das auf dem Cloud-KI-Agenten läuft: das Konto, in dem er handelt, ob er etwas ändern darf und welche Änderungen. **Verbindung testen** im Menü **⋯** neben dem Status des Agenten führt es aus.
- `cloud dry-run CHANGE RESOURCE [--flag value]` – das andere Lesen, das auf dem Cloud-KI-Agenten läuft: eine Änderung, genau so geschrieben, wie sie laufen würde, geprüft, ohne sie vorzunehmen. Der Agent prüft sie so, wie er es vor der Änderung täte (seinen Schreibzugriff, die Änderungen, die er vornehmen darf, das Konto, das vorausgesetzte Tag, den Zustand der Ressource und die Grenzen einer Skalierung), liest den Wert, den sie ersetzen würde, und hält vor dem Aufruf an, der sie vornimmt. Er antwortet, ob die Änderung laufen würde, was sie ersetzen würde und wie sie rückgängig gemacht würde, oder warum sie abgelehnt würde.

`--limit` beträgt standardmäßig 50 Zeilen, höchstens 200. Die Antwort eines Lesevorgangs wird bei 64 KB abgeschnitten, an einem Zeilenende, und ein Konto nimmt höchstens 30 Live-Lesevorgänge pro Minute an. KI fragen, auf der Seite einer Cloud-Ressource geöffnet, führt diese Lesevorgänge auf dem Konto der Ressource aus.

## So funktionieren Korrekturen

Korrekturen sind aus, bis Sie sie einschalten, und dafür braucht es zwei Einstellungen am Agenten: `ONEUPTIME_AI_FIXES` auf einen anderen Modus als `off` gesetzt (siehe [Was die KI tun darf, vom Agenten festgelegt](#was-die-ki-tun-darf-vom-agenten-festgelegt)) und `ONEUPTIME_AI_ALLOW_WRITES=true` (siehe [Schreibzugriff am Agenten](#schreibzugriff-am-agenten)). Eine allein ändert nichts. Ein Agent, der älter ist als `ONEUPTIME_AI_FIXES`, übernimmt **Korrekturen** stattdessen von der Seite des KI-Agenten der Ressource. Korrekturen brauchen außerdem KI, die für das Projekt aktiviert ist (**KI aktivieren** unter Projekteinstellungen → KI → KI-Funktionen), was sie ist, sofern niemand sie ausgeschaltet hat. Wird sie ausgeschaltet, stoppt das sofort jeden Befehl, den OneUptime AI sendet, auch den nächsten Befehl eines genehmigten Plans und ein Rollback; nur **Verbindung testen** im Menü **⋯** neben dem Status des Agenten läuft weiter. Zwei Projektschalter entscheiden, ob überhaupt etwas Neues behoben wird: **Neue Vorfälle automatisch beheben** (unter **Vorfälle → KI → Einstellungen**) und **Neue Warnungen automatisch beheben** (unter **Warnungen → KI → Einstellungen**) starten ausgeschaltet, und bis einer davon an ist, wird nichts Neues dieser Art behoben. Die Zeile **Korrekturen** der Seite **KI-Agent** zeigt, wie beide stehen, mit einem Link zu jedem, der aus ist.

Ein Agent, der bereits einen Befehl hält, wenn **KI aktivieren** ausgeschaltet wird, wird bei seinem nächsten Heartbeat angewiesen aufzuhören: Ein Befehl, der noch nicht begonnen hat, beginnt nicht, und ein Cloud-KI-Agent sendet nie eine Änderung, die er noch nicht gesendet hat.

### Korrekturmodi

Korrekturen haben dieselben vier Modi wie auf einem Kubernetes-Cluster – `ONEUPTIME_AI_FIXES` schreibt sie `off`, `ask-for-approval`, `automatic` und `bypass-approval`:

- **Aus** – die KI untersucht nur.
- **Genehmigung anfordern** – nach der Ursachenanalyse diagnostiziert OneUptime AI mit Lesebefehlen und stellt den kleinsten Plan zusammen, der die Ursache angeht, zum Beispiel `docker restart web`. Der Plan erscheint am Vorfall oder an der Warnung mit seiner Begründung, der erwarteten Wirkung und dem Rollback; ein Mensch genehmigt ihn mit einem Klick, und OneUptime führt genau diese Befehle aus.
- **Automatisch** – sichere Änderungen (**SafeWrite**) laufen von selbst; eine riskantere Änderung (**RiskyWrite**) wird zur Genehmigung vorgeschlagen, es sei denn, die Befehls-Zulassungsliste der Ressource nennt genau ihre Form.
- **Genehmigung umgehen** – jede Änderung, die die Richtlinie erlaubt, riskantere eingeschlossen, läuft von selbst. Was immer einen Menschen braucht, wartet weiterhin auf einen. Verlangt das Projekt, dass zwei Personen eine riskantere Korrektur genehmigen, wird eine riskantere Änderung stattdessen zu ihrer Genehmigung vorgeschlagen.

Nachdem eine Korrektur gelaufen ist, beobachtet OneUptime die Monitore des Vorfalls oder der Warnung. Erholen sie sich nicht, läuft der Rollback des Plans, und OneUptime AI stellt einen weiteren Plan zusammen, mit dem gescheiterten Versuch vor Augen – höchstens zwei Runden pro Vorfall oder Warnung. Im Modus **Automatisch** fragt diese zweite Runde nach Genehmigung; bei **Genehmigung umgehen** läuft auch sie von selbst. Unbeaufsichtigte Korrekturen sind durch einen Schutzschalter auf drei pro Ressource und Stunde begrenzt: Darüber hinaus, oder solange eine andere unbeaufsichtigte Runde von OneUptime AI dieselbe Ressource noch ändert oder überprüft, schlägt eine Runde ihren Plan zur Genehmigung vor, statt ihn auszuführen.

Ein Vorfall oder eine Warnung bekommt eine einzige KI-Korrekturspur. Ist er oder sie mit einem Kubernetes-Cluster verknüpft, dessen Korrekturen eingeschaltet sind, läuft die Runde des Clusters und keine Ressourcenrunde. Andernfalls bekommt die erste verknüpfte Ressource mit eingeschalteten Korrekturen und einem bereiten Agenten die Runde, in dieser Reihenfolge: Docker-Host, Podman-Host, Docker-Swarm-Cluster, Proxmox-Cluster, VMware vCenter, Ceph-Cluster, Datenbankserver, Host, AWS-Konto, Azure-Abonnement, Google-Cloud-Projekt, OpenStack-Cloud, XCP-ng-Pool. Die Runde ändert nur diese Ressource.

### Sicher, riskanter und nie

| Stufe | Was sie bedeutet | Läuft |
| -------------- | ------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------ |
| **Read** | Betrachtet die Ressource und ändert nichts | In Untersuchungen und Korrekturrunden, immer |
| **SafeWrite** | Eine umkehrbare Änderung an genau einem benannten Objekt: einen Container neu starten, eine VM starten, eine OSD als in markieren, eine Unit neu starten | Von selbst in **Automatisch** und **Genehmigung umgehen**; nach Genehmigung in **Genehmigung anfordern** |
| **RiskyWrite** | Eine Änderung, die etwas lahmlegen oder ändern kann, was läuft: stoppen, killen, herunterfahren, auf null skalieren, ein neues Image, mehrere Objekte auf einmal | Von selbst in **Genehmigung umgehen** oder in **Automatisch**, wenn die Zulassungsliste sie nennt; sonst nach Genehmigung |
| **Denied** | Alles andere – vor allem alles, was Code ausführt, Daten löscht, Anmeldedaten liest oder was die Richtlinie nicht kennt | Nie, selbst wenn ein Mensch es genehmigt |

Einige riskantere Änderungen **brauchen immer einen Menschen**, in jedem Modus, Genehmigung umgehen eingeschlossen, und kein Eintrag der Zulassungsliste ändert das – sie sind in den Tabellen unten entsprechend gekennzeichnet.

Ein Projekt kann außerdem verlangen, dass zwei Personen eine Korrektur genehmigen, die eine riskantere Änderung enthält; dann läuft keine riskantere Änderung von selbst, auch nicht über die Zulassungsliste oder Genehmigung umgehen: siehe [Zwei Personen genehmigen eine riskantere Korrektur](/docs/ai/ai-sre#zwei-personen-genehmigen-eine-riskantere-korrektur).

### Korrekturen auf Docker- und Podman-Hosts

| | Befehle |
| ------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Sicher** | `docker restart web` (`-t 30` ist in Ordnung), `docker start web`, `docker unpause web` – ein Container |
| **Riskanter** | `docker stop web`, `docker kill -s TERM web` (TERM, INT, HUP, QUIT, USR1, USR2 oder KILL), `docker pause web`, `docker update --memory 1g web` (auch `--memory-swap`, `--memory-reservation`, `--cpus`, `--cpu-shares`, `--restart`, `--pids-limit`) und `docker restart web api` (mehrere Container) |
| **Immer ein Mensch** | — |
| **Nie** | `docker exec web sh`, `docker run nginx`, `docker rm web`, `docker system prune`, `docker cp web:/etc/passwd .`, `docker compose up -d`, create, build, pull, push, login, commit, save, load, Netzwerk- und Volume-Änderungen, Swarm-Befehle und jedes andere `update`-Flag |

### Korrekturen auf Docker-Swarm-Clustern

| | Befehle |
| ------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Sicher** | `docker service update --force web` (ein rollierender Neustart), `docker service rollback web`, `docker service scale web=3` (auf 1 oder mehr) – ein Dienst |
| **Riskanter** | `docker service scale web=0`, `docker service update --image nginx:1.27 web`, `docker service update --replicas 5 web`, `docker service update --limit-memory 1g web` (auch CPU-Limits, Reservierungen und die Update-Richtlinie), `docker node update --availability active node-1` |
| **Immer ein Mensch** | `docker node update --availability drain node-1`, `docker node update --availability pause node-1` |
| **Nie** | `docker service rm web`, `docker stack deploy -c stack.yml shop`, `docker secret ls`, `docker node rm node-1`, `docker service update --env-add A=b web` (Umgebung, Mounts, Secrets, Netzwerke, Ports, Benutzer), Configs, Beförderung und Labels von Knoten sowie `docker restart web` – einen Container auf dem Manager zu ändern ist keine Swarm-Korrektur |

Unmittelbar bevor eine Änderung läuft, schlagen die KI-Agenten für Docker, Podman und Docker Swarm ihr Ziel in der Engine nach und lehnen eine Änderung ab, deren Ziel sie zu mehr macht, als ihre Stufe sagt: einen mit `--rm` gestarteten Container stoppen oder killen (docker würde ihn und seine anonymen Volumes löschen), einen gestoppten Einmal-Container starten, den `docker compose run` angelegt hat (sein Job würde erneut laufen), und jedes Update, jede Skalierung oder jeden Rollback eines Swarm-Job-Dienstes (`replicated-job` oder `global-job`: Jedes davon führt den Job erneut aus). Eine solche Änderung bleibt einem Menschen überlassen, wer auch immer sie genehmigt hat.

### Korrekturen auf Proxmox-Clustern

Eine Korrektur ist `create` und ein API-Pfad – ein `POST` an die Proxmox-VE-API. `{type}` ist `qemu` für eine VM und `lxc` für einen Container. Der Agent verfolgt den Task, den eine Korrektur startet, bis er endet, sodass ein Gast, der nicht startet, als gescheiterte Korrektur gemeldet wird, mit dem Log des Tasks.

| | Befehle |
| ------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Sicher** | `pvesh create /nodes/pve1/qemu/101/status/start`, `pvesh create /nodes/pve1/lxc/102/status/start`, `pvesh create /nodes/pve1/qemu/101/status/resume`, `pvesh create /nodes/pve1/qemu/101/status/reboot` – ein Gast |
| **Riskanter** | `pvesh create /nodes/pve1/qemu/101/status/shutdown`, `pvesh create /nodes/pve1/qemu/101/status/stop`, `pvesh create /nodes/pve1/qemu/101/status/suspend`, `pvesh create /nodes/pve1/qemu/101/status/reset` und `pvesh create /nodes/pve1/services/pveproxy/restart` (Start, Neustart oder Reload von pveproxy, pvedaemon, pvestatd, pve-ha-lrm, pve-ha-crm, spiceproxy, pvescheduler, pve-firewall, chrony, cron oder postfix) |
| **Immer ein Mensch** | `pvesh create /nodes/pve1/qemu/101/migrate --target pve2`, `pvesh create /nodes/pve1/services/corosync/restart` (sowie Starten, Neustarten oder Neuladen von `pve-cluster`) |
| **Nie** | `pvesh set /nodes/pve1/qemu/101/config --memory 4096` (jede Konfigurationsänderung), `pvesh delete /nodes/pve1/qemu/101`, `pvesh create /nodes/pve1/services/pveproxy/stop` (Stoppen eines Knotendienstes), `pvesh create /nodes/pve1/status --command reboot` (Neustart oder Herunterfahren eines Knotens), `pvesh create /nodes/pve1/stopall`, `pvesh create /nodes/pve1/qemu/101/snapshot --snapname before`, `pvesh get /access/users`, `pvesh create /nodes/pve1/qemu/101/vncproxy`, `pvesh create /nodes/pve1/qemu/101/agent/exec --command ls` |

### Korrekturen auf VMware vCenter

Jede VM wird exakt benannt – am besten über ihren vollständigen Inventarpfad, da govc einen bloßen Namen auf jede VM anwendet, die ihn trägt, in jedem Ordner – und jeder ESXi-Host nur über seinen Namen, da ein Pfad einen ganzen Cluster benennen kann. Keine Platzhalter und keine Managed-Object-Referenzen (`vm-42`), und die Flags stehen vor den Namen.

| | Befehle |
| ------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Sicher** | `govc vm.power -on /DC/vm/web-01`, `govc vm.power -r /DC/vm/web-01` (ein sauberer Neustart des Gasts über VMware Tools) – eine VM, über ihren Inventarpfad benannt |
| **Riskanter** | `govc vm.power -s web-01` (Herunterfahren des Gasts), `govc vm.power -off web-01`, `govc vm.power -reset web-01`, `govc vm.power -suspend web-01` (`-force` nur mit `-off` oder `-reset`), `govc vm.power -on web-01 web-02` (mehrere VMs), `govc vm.power -on web-01` (ein bloßer Name: jede VM namens web-01), `govc host.maintenance.exit esx-01` |
| **Immer ein Mensch** | `govc vm.migrate -host esx-02 web-01`, `govc host.maintenance.enter esx-01` |
| **Nie** | `govc vm.destroy web-01` (sowie create, clone, change, register), `govc snapshot.create -vm web-01 before`, `govc guest.run -vm web-01 ls`, `govc vm.info -e web-01`, `govc env`, `govc host.esxcli -host esx-01 system version get`, Geräte und Festplatten, Dateizugriff auf Datastores, Hinzufügen, Entfernen, Neustarten und Herunterfahren von Hosts, Berechtigungen, Rollen, Sitzungen und Lizenzen |

### Korrekturen auf Ceph-Clustern

Jede Korrektur benennt eine OSD (`3` oder `osd.3`), eine PG (`1.2f`), einen Daemon (wie `ceph orch ps` ihn auflistet), einen Dienst oder einen Absturzbericht.

| | Befehle |
| ------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Sicher** | `ceph osd in 3`, `ceph osd unset noout` (auch norebalance, nobackfill, norecover, noscrub, nodeep-scrub, pause), `ceph orch daemon restart osd.3`, `ceph pg scrub 1.2f`, `ceph pg deep-scrub 1.2f` und das Archivieren eines Absturzberichts |
| **Riskanter** | `ceph osd out 3`, `ceph osd down 3`, `ceph osd set noout`, `ceph osd reweight 3 0.8`, `ceph pg repair 1.2f`, `ceph mgr fail`, `ceph orch daemon stop osd.3`, `ceph orch restart rgw.default`, `ceph crash archive-all`, `ceph balancer on` |
| **Immer ein Mensch** | `ceph osd set pause` (es stoppt alle Client-I/O), `ceph osd pool set rbd size 3` (und `min_size`) |
| **Nie** | `ceph osd purge 3` (sowie destroy, rm, lost, Änderungen an der CRUSH-Map), `ceph osd pool delete rbd` (sowie Anlegen, Umbenennen oder jede andere Pool-Einstellung), `ceph auth ls`, `ceph config-key ls`, `ceph tell osd.3 injectargs --debug-osd 20`, `ceph --id admin status`, `config`, `daemon`, Änderungen an fs und mon, `mgr module enable`, `orch apply`, `crash rm` |

### Korrekturen auf OpenStack-Clouds

Im Agenten gibt es kein `openstack`-Binary. Jede Änderung ist der eine Aufruf an die API der Cloud, den sie nennt, ausgeführt mit Anmeldedaten, die der Agent nur für Änderungen aufbewahrt. Eine Änderung hat genau eine Schreibweise, in der Reihenfolge unten: Eine andere Reihenfolge der Flags, eine Abkürzung oder ein Flag, das auch der echte Client kennt, wird abgelehnt, sodass das, was ein Mensch genehmigt, was ein Eintrag der Zulassungsliste nennt und was läuft, dieselben Wörter sind. Bevor der Agent eine Änderung vornimmt, liest er, was sie berührt, und lehnt sie ab, wenn er das nicht kann.

| | Befehle |
| ------------------- | -------- |
| **Sicher** | `openstack server start 358ee736-ba74-40ba-a354-7ead413c5df6`, `openstack server reboot --soft 358ee736-ba74-40ba-a354-7ead413c5df6`, `openstack compute service set --enable compute-01 nova-compute`, `openstack network agent set --enable d7e6c5b4-a392-4180-b6f5-e4d3c2b1a098` |
| **Riskanter** | `openstack server reboot --hard 358ee736-ba74-40ba-a354-7ead413c5df6`, `openstack server migrate 358ee736-ba74-40ba-a354-7ead413c5df6`, `openstack server migrate live 358ee736-ba74-40ba-a354-7ead413c5df6`, `openstack compute service set --disable --disable-reason maintenance compute-01 nova-compute`, `openstack network agent set --disable d7e6c5b4-a392-4180-b6f5-e4d3c2b1a098` |
| **Immer ein Mensch** | `openstack server evacuate 358ee736-ba74-40ba-a354-7ead413c5df6` – eine Evakuierung beliebig vieler Instanzen, in jedem Modus, was auch immer die Zulassungsliste sagt, weil Nova eine erst annimmt, wenn der Host ausgefallen ist |
| **Nie** | `openstack server delete 358ee736-ba74-40ba-a354-7ead413c5df6`, `openstack volume delete 358ee736-ba74-40ba-a354-7ead413c5df6`, `openstack project delete 9aee824cac87464292adffc328de1662`, `openstack user list`, `openstack role add --user a --project b c`, `openstack quota set --instances 100 abc`, `openstack security group delete abc`, `openstack server set --state active 358ee736-ba74-40ba-a354-7ead413c5df6`, `openstack volume set --state available 358ee736-ba74-40ba-a354-7ead413c5df6`, `openstack compute service set --down compute-01 nova-compute`, `openstack server stop 358ee736-ba74-40ba-a354-7ead413c5df6` und jeder Befehl, der hier nicht aufgeführt ist |

Die Karte der Korrektur sagt, wie viele Instanzen und Projekte eine Änderung berührt und welche, so wie der Agent sie gelesen hat: `openstack dry-run <change>` ist dieser Lesezugriff, und eine Untersuchung kann ihn ebenfalls ausführen. Eine Evakuierung, die der Agent nicht vollständig lesen kann, wird nicht vorgeschlagen. Jede Korrektur ist ein Änderungsereignis im Feed jedes Teils, den sie berührt hat, und in dem der Cloud, mit dem Namen dessen, der sie genehmigt hat. Bei einem privaten Vorfall oder einer privaten Warnung sagt es nur, dass eine Korrektur ausgeführt wurde. Ein kaltes `server migrate` lässt die Instanz in `VERIFY_RESIZE`, bis ein Mensch es bestätigt, was OneUptime AI nie tut.

Korrekturen sind hier ausgeschaltet, bis Sie sich zweimal dafür entscheiden, anders als bei anderen Ressourcen: `ONEUPTIME_AI_ALLOW_WRITES=true` allein lässt **Was die KI tun darf** auf Aus und braucht die Anmeldedaten für Änderungen, bevor es überhaupt etwas tut. [Die Anleitung zum OpenStack-Agenten](/docs/telemetry/openstack#die-credential-für-änderungen) beschreibt, wie Sie diese Anmeldedaten mit den geringsten nötigen Rechten erstellen, für jede Art, eine Cloud bereitzustellen.

### Korrekturen auf XCP-ng-Pools

Eine Korrektur ist `rest post` und eine Aktion eines Objekts, etwa `vms/<uuid>/actions/start`: ein `POST` an die REST-API von Xen Orchestra, ausgeführt mit einem zweiten Token, `ONEUPTIME_AI_XO_WRITE_TOKEN`, eines Benutzers, dessen Rolle die Korrekturen erlaubt, und mit nichts anderem. Das Lese-Token an seiner Stelle wird abgelehnt. Vor der Änderung liest der Agent das Objekt mit dem Lese-Token: Eines aus einem anderen Pool wird abgelehnt, eine bereits vorgenommene Änderung (eine laufende VM starten) wird nicht noch einmal vorgenommen, und eine, die der Zustand des Objekts nicht zulässt, sagt, was stattdessen auszuführen ist. Dann verfolgt er die Task von Xen Orchestra bis zu ihrem Ende, innerhalb des Zeitlimits des Befehls, und liest das Objekt erneut, sodass die Ausgabe der Korrektur mit seinem Zustand nach der Änderung endet.

| | Befehle |
| ------------------- | -------- |
| **Sicher** | `xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/start` (`hostId=<uuid>`, um sie auf einem bestimmten Host zu starten), `xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/resume`, `xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/unpause`, `xo-cli rest post pbds/4d3c2b1a-9f8e-4d7c-8b6a-5f4e3d2c1b0a/actions/plug`, `xo-cli rest post schedules/cf7249f8-d20b-494f-97f4-b1f32f94e780/actions/run` – eine VM, ein PBD oder ein Backup-Zeitplan |
| **Riskanter** | `xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/clean_reboot`, `xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/hard_reboot`, `xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/clean_shutdown`, `xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/hard_shutdown`, `xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/suspend`, `xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/pause`, `xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/snapshot name_label=before-fix`, `xo-cli rest post hosts/a1b2c3d4-0000-4e5f-8a9b-0c1d2e3f4a5b/actions/enable` |
| **Immer ein Mensch** | `xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/migrate hostId=a1b2c3d4-0000-4e5f-8a9b-0c1d2e3f4a5b` (auf einen anderen Host desselben Pools, auf ihrem Speicher), `xo-cli rest post hosts/a1b2c3d4-0000-4e5f-8a9b-0c1d2e3f4a5b/actions/restart_toolstack` |
| **Nie** | `xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/revert_snapshot`, `xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/clone`, `xo-cli rest post hosts/a1b2c3d4-0000-4e5f-8a9b-0c1d2e3f4a5b/actions/disable`, `xo-cli rest post hosts/a1b2c3d4-0000-4e5f-8a9b-0c1d2e3f4a5b/actions/evacuate`, `xo-cli rest post hosts/a1b2c3d4-0000-4e5f-8a9b-0c1d2e3f4a5b/actions/clean_shutdown`, `xo-cli rest post pbds/4d3c2b1a-9f8e-4d7c-8b6a-5f4e3d2c1b0a/actions/unplug`, `xo-cli rest delete vms/613f541c-4bed-fc77-7ca8-2db6b68f079c`, `xo-cli rest patch vms/613f541c-4bed-fc77-7ca8-2db6b68f079c`, `xo-cli rest get users`, `xo-cli vm.stop id=613f541c-4bed-fc77-7ca8-2db6b68f079c` und jede hier nicht aufgeführte Aktion, auch die eines Pools oder eines Speicher-Repositorys |

Ein Start wird durch ein Herunterfahren rückgängig gemacht, ein Suspendieren durch ein Fortsetzen und eine Pause durch ein Aufheben der Pause; das nutzt das Rollback einer Korrektur. Ein Snapshot bleibt, bis ein Mensch ihn löscht, und eine Migration, das Einhängen eines PBD, das Aktivieren eines Hosts und ein Neustart des Toolstacks haben kein Rückgängigmachen, das der Agent ausführen darf. Die Xen-Orchestra-Rolle des Schreib-Tokens ist die harte Grenze: [Das README des XCP-ng-Agenten](https://github.com/OneUptime/oneuptime/tree/main/agents/XcpNgAgent#fixes) listet die Rechte auf, die jede Korrektur braucht.

### Korrekturen auf Datenbankservern

`12345` unten ist eine Sitzungs-ID, wie `db sessions` sie ausgibt: die PostgreSQL-PID, die ID in der MySQL-Processlist, die Redis-Client-ID oder die MongoDB-opid. Der Agent schlägt die Sitzung zuerst nach und berührt nie seine eigene Verbindung, einen Server- oder Replikationsthread oder eine Sitzung, die es nicht gibt.

| | Befehle |
| ------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Sicher** | `db cancel-query 12345` – bricht die Anweisung ab, die eine Sitzung ausführt; die Sitzung bleibt verbunden (PostgreSQL, MySQL/MariaDB, MongoDB) |
| **Riskanter** | `db terminate-session 12345` – trennt eine Sitzung und rollt ihre offene Transaktion zurück (PostgreSQL, MySQL/MariaDB, Redis) |
| **Immer ein Mensch** | — |
| **Nie** | `db query "SELECT 1"`, `db sql DROP TABLE users` – kein SQL, keine Änderungen an Einstellungen (`ALTER SYSTEM`, `SET GLOBAL`, `CONFIG SET`), kein `FLUSHALL`, kein `SHUTDOWN`, keine Änderung an Schema, Daten, Benutzern oder Replikation |

### Korrekturen auf Hosts

Units werden mit ihrem vollen Namen benannt: `systemctl restart nginx` startet `nginx.service` neu.

| | Befehle |
| ------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Sicher** | `systemctl restart nginx`, `systemctl start nginx`, `systemctl reload nginx`, `systemctl reset-failed nginx` (auch `try-restart` und `reload-or-restart`) – eine Service-, Socket-, Timer- oder Path-Unit |
| **Riskanter** | `systemctl stop nginx`, `systemctl restart nginx php-fpm` (mehrere Units), `journalctl --vacuum-size=500M` (auch `--vacuum-time`, `--vacuum-files`) und `systemctl reset-failed` ohne Unit |
| **Immer ein Mensch** | `systemctl restart sshd` und jede andere Änderung an einer geschützten Unit (ssh, `systemd-*`, udev, dbus, polkit, NetworkManager, networking, getty und autovt, docker, containerd, podman, kubelet, die Firewall, `user@` und die Units für Paket-Upgrades wie `apt-daily-upgrade` und `unattended-upgrades`), `systemctl restart docker`, `systemctl restart local-fs.target` (jede `.target`-, `.mount`-, `.automount`- oder `.swap`-Unit), `kill -TERM 4242` (einem Prozess ein Signal senden) |
| **Nie** | `systemctl enable nginx` (sowie disable, mask, edit), `systemctl daemon-reload`, `systemctl reboot` (sowie poweroff, halt, suspend, rescue und ihre Units wie `reboot.target` und `runlevel6.target`), `systemctl start debug-shell` (eine Root-Shell ohne Passwort), `systemctl cat nginx`, `systemctl show nginx -p Environment`, `journalctl -f -u nginx`, `ip link set eth0 down`, `kill -9 1`, `cat /etc/shadow`, `bash -c uptime`, `sudo systemctl restart nginx`, `dmesg --clear`, `ss -K` |

### Korrekturen auf Cloud-Konten

Die **Umgebung** in den **Einstellungen** eines Kontos entscheidet nicht darüber, wie Korrekturen laufen: Sie hält nur [Abschaltzeitpläne](/docs/telemetry/cloud-costs#abschaltzeitpläne) und [KI-Regeln für Einsparungen](/docs/telemetry/cloud-costs#ki-regeln-für-einsparungen) zurück. Ein Konto, das als **Produktion** markiert ist, bekommt seine Korrekturen so, wie es seine Seite **KI-Agent** sagt. Soll eine Person jede davon genehmigen, wählen Sie dort **Genehmigung anfordern**.

Eine Änderung nennt eine Ressource über ihre ID, wie ein Lesevorgang, und läuft nur auf einer Ressource, die das Inventar des Kontos auflistet, sodass OneUptime AI nie etwas ändert, von dem OneUptime nicht weiß, dass es da ist. Bevor er eine Änderung vornimmt, liest der Agent den Wert, den die Änderung ersetzt, etwa die Anzahl vor einer Skalierung oder die Version vor einem Rollback, und OneUptime schreibt aus diesem Wert das Rückgängigmachen der Änderung, sodass eine Korrektur, die nicht geholfen hat, exakt zurückgesetzt wird. Eine Ressource, deren Tags sagen, dass Code sie deklariert (ein CloudFormation-Stack, Terraform, Pulumi und Ähnliches), bekommt ihre Korrektur in jedem Modus immer nur zur Genehmigung vorgeschlagen, weil das nächste Anwenden des Codes den alten Wert zurückbringen würde; der Plan nennt den Code, dem sie gehört. Die Stufe einer Änderung hängt von der Art der Ressource ab, die sie ändert:

| Änderung | AWS | Azure | Google Cloud |
| -------------------- | --------------------------------------------- | --------------------------------------------------------------------------- | -------------------------------------------------- |
| `restart-service` | Sicher: ECS-Dienst; Riskanter: App-Runner-Dienst, Elastic-Beanstalk-Umgebung | Riskanter: App Service oder Function App, Container App, Containergruppe | — |
| `start-instance` | Sicher: EC2-Instanz, RDS-Instanz | Sicher: virtuelle Maschine, Containergruppe | Sicher: Compute-Engine-VM |
| `scale-out` | Sicher: ECS-Dienst, Auto-Scaling-Gruppe | Sicher: App-Service-Plan, VM-Skalierungsgruppe | Sicher: Cloud-Run-Dienst, verwaltete Instanzgruppe, App-Engine-Dienst |
| `scale-in` | Riskanter: ECS-Dienst, Auto-Scaling-Gruppe | Riskanter: App-Service-Plan, VM-Skalierungsgruppe | Riskanter: Cloud-Run-Dienst, verwaltete Instanzgruppe, App-Engine-Dienst |
| `reboot-instance` | Riskanter: EC2-Instanz, RDS-Instanz | Riskanter: virtuelle Maschine, flexibler PostgreSQL-Server, flexibler MySQL-Server | Riskanter: Compute-Engine-VM, Cloud-SQL-Instanz |
| `roll-back-service` | Riskanter: ECS-Dienst, Lambda-Alias | Riskanter: App Service oder Function App, Container App | Riskanter: Cloud-Run-Dienst, App-Engine-Dienst |
| `set-concurrency` | Riskanter: Lambda-Funktion | — | Riskanter: Cloud-Run-Dienst |
| `fail-over-database` | Immer ein Mensch: Aurora-Cluster, RDS-Instanz | Immer ein Mensch: SQL-Failovergruppe | Immer ein Mensch: Cloud-SQL-Instanz |
| `stop-instance` | Immer ein Mensch: EC2-Instanz | Immer ein Mensch: virtuelle Maschine, Containergruppe | Immer ein Mensch: Compute-Engine-VM |
| `redrive-queue` | Immer ein Mensch: SQS-Warteschlange | — | — |

**Eine Korrektur, die bleibt.** Bei einer Änderung, die der Code deklariert, einer Skalierung, einer Parallelität oder einem Zurücksetzen, macht **Pull Request für den Code eröffnen** unter dem Schritt sie dauerhaft. OneUptime sucht den Code in den mit Code verbundenen Repositorys, anhand der Tags der Ressource und der Dateien der Repositorys, fragt nach dem Repository, bevor etwas eröffnet wird, und startet dort eine Aufgabe, die dieselbe Änderung im Code vornimmt, neben der Live-Änderung oder statt ihrer. Der Schritt zeigt dann, wie es um den Pull Request steht, und verlinkt ihn, und der Feed des Incidents oder Alerts und damit seine Slack- und Microsoft-Teams-Kanäle nennen, wer gefragt hat, und verlinken den Pull Request, sobald er offen ist.

Bevor etwas eröffnet wird, sagt der Dialog, dass jeder mit Zugriff auf das Repository den Pull Request sehen kann, mit der Änderung und ihrer Beschreibung. Bei einem privaten Vorfall oder einer privaten Warnung braucht **Pull Request für den Code eröffnen**, was das Genehmigen der Korrektur braucht, über die Teams, denen der Datensatz gehört, und ist für alle anderen gesperrt und sagt, warum, und die Aufgabe, die es startet, wird nur um die Änderung gebeten und liest nichts über den Datensatz.

`scale-out` bleibt innerhalb des Maximums der Gruppe und verdoppelt die Anzahl höchstens, wo die Plattform keines setzt; `scale-in` geht nie unter das Minimum oder auf null. `roll-back-service` wechselt zu der Version, die vorher lief, oder zu der, die `--to` nennt; bei einem App Service tauscht es einen Bereitstellungsslot (`--slot`) zurück. Ausgeschrieben lautet eine Änderung `cloud scale-out arn:aws:ecs:us-east-1:123456789012:service/prod/web --count 4`.

**Nie**, selbst wenn ein Mensch es genehmigt: etwas löschen oder beenden, IAM, Sicherheitsgruppen und Firewallregeln, Secrets und Schlüssel, Inhalte von Speichern und Datenbanken, Instanztypen, Snapshots und Wiederherstellungen, eine Warteschlange leeren, das Minimum oder Maximum einer Gruppe und alles, was nicht in der Tabelle steht.

Bevor jemand eine Korrektur genehmigt, die ein Cloud-Konto ändert, führt OneUptime für jede vorgeschlagene Änderung einen Probelauf aus, und die Karte der Korrektur am Vorfall oder an der Warnung zeigt die Antwort unter der Änderung: Sie würde laufen, mit dem Aufruf, den sie machen würde, und ihrer Rückgängigmachung; sie würde abgelehnt, und warum; oder der Probelauf konnte nicht abgeschlossen werden. **Probelauf wiederholen** prüft noch einmal. Ein Probelauf ändert nichts: Der Agent hält vor dem Aufruf an, der die Änderung vornehmen würde, und auf AWS darf die Sitzung der Schreibrolle, die er nutzt, nur lesen.

Auf der Karte der Korrektur und in ihrer Slack- und Microsoft-Teams-Nachricht sagt eine Cloud-Änderung außerdem in klaren Worten, was sie tut, über ihrem genauen Befehl: „ECS-Dienst web: auf 4 Tasks hochskalieren“. Die Worte werden mit der Grammatik des Katalogs aus dem Befehl gelesen, nie aus dem, was OneUptime AI geschrieben hat. Plant OneUptime AI eine Korrektur für ein Konto, erfährt es, womit der Vorfall oder die Warnung dort verknüpft ist: mit seinen Cloud-Ressourcen, über die IDs, mit denen eine Änderung sie benennt, und mit seinen App-Platforms-Umgebungen, in denen eine Korrektur die dort laufenden Dienste ändert.

### Die Befehls-Zulassungsliste

Im Modus **Automatisch** lässt die **Befehls-Zulassungsliste** der Ressource auf der Seite des KI-Agenten riskantere Befehle, die Sie nennen, ohne Genehmigung laufen. Sie wird Wort für Wort mit dem Befehl abgeglichen, nicht als Text:

- `*` steht für genau **ein ganzes Wort** – einen Namen, eine ID, einen Wert –, nie für einen Teil eines Wortes und nie für zusätzliche Wörter oder Flags. `docker update --memory * web` erlaubt jedes Speicherlimit für `web`; `docker stop web-*` passt auf nichts, weil `*` nie für einen Teil eines Wortes steht.
- Jedes Wort des Befehls muss im Eintrag stehen, Flags eingeschlossen, und der Eintrag muss nach dem Programm mindestens zwei Wörter haben. `*` darf nicht für das Verb stehen: `docker *` und `docker * web` werden beim Speichern abgelehnt.
- Ein Eintrag, der nie eine Änderung vorab genehmigen kann, wird abgelehnt: ein nur lesender Befehl (Lesevorgänge brauchen nie eine Genehmigung), ein Befehl, den die Richtlinie verweigert, oder einer für eine andere Art von Ressource. Eine Liste fasst höchstens 50 Einträge von höchstens 500 Zeichen.
- Ein Eintrag mit einem `*` an der Stelle des Ziels – `docker stop *` genehmigt vorab das Stoppen **jedes** Containers – bittet Sie um Bestätigung, bevor er gespeichert wird.
- Ein Proxmox-Pfad ist ein Wort und kann daher kein `*` enthalten: Schreiben Sie einen Eintrag pro Gast, etwa `pvesh create /nodes/pve1/qemu/100/status/shutdown`.
- Bei einer OpenStack-Cloud wird ein Eintrag für eine Evakuierung beim Speichern abgelehnt: Sie fragt immer einen Menschen, daher würde er nichts vorab genehmigen.
- Auch ein XCP-ng-Pfad ist ein Wort: Schreiben Sie einen Eintrag pro VM, etwa `xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/clean_reboot`. Ein Eintrag für eine Migration oder einen Neustart des Toolstacks wird beim Speichern abgelehnt, da beide immer einen Menschen fragen.
- Nichts auf der Zulassungsliste setzt sich über eine Änderung hinweg, die immer einen Menschen braucht, oder über einen Befehl, den die Richtlinie verweigert.

Ein gültiger Eintrag pro Ressource: `docker stop web` (Docker und Podman), `docker service update --image nginx:1.27 web` (Docker Swarm), `pvesh create /nodes/pve1/qemu/100/status/shutdown` (Proxmox), `govc vm.power -off web-01` (VMware), `ceph osd out 3` (Ceph), `db terminate-session 12345` (Datenbanken), `systemctl stop nginx` (Hosts), `cloud scale-in arn:aws:ecs:us-east-1:123456789012:service/prod/web --count 2` (AWS), `cloud restart-service /subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/prod/providers/Microsoft.Web/sites/web` (Azure), `cloud reboot-instance //compute.googleapis.com/projects/my-project/zones/us-central1-a/instances/web-1` (Google Cloud), `openstack server reboot --hard 358ee736-ba74-40ba-a354-7ead413c5df6` (OpenStack-Clouds), `xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/clean_reboot` (XCP-ng-Pools).

### Wer sie ändern darf

Solange der Agent Untersuchung und Korrekturen festlegt, ändern sie sich dort, wo er läuft, wer auch immer Sie sind, und das Folgende gilt nur für die Befehls-Zulassungsliste. Bei einem Agenten, der älter ist als diese Einstellungen und sie der Seite des KI-Agenten überlässt: Korrekturen einschalten – jeder Wechsel weg von **Aus**, **Genehmigung anfordern** eingeschlossen – und sie lockern – zu **Automatisch** oder **Genehmigung umgehen** wechseln oder einen Eintrag zur Zulassungsliste hinzufügen – erfordert einen Projektinhaber, einen Projektadministrator oder die Berechtigung **Edit AI Rule**, also dieselben Personen, die eine KI-Regel anlegen dürfen, die ohne Nachfrage behebt. **Agent zurücksetzen** erfordert dieselben Personen. Verschärfen – **Aus**, ein weniger autonomer Modus, Einträge der Zulassungsliste entfernen – und der Schalter **Untersuchen** stehen jedem offen, der die Ressource bearbeiten darf, ebenso **Verbindung testen** und das Genehmigen einer Korrektur, die OneUptime AI für sie vorschlägt. All das erfordert die Berechtigung, genau diese Ressource zu bearbeiten: Eine Berechtigung, die auf bestimmte Labels oder auf die Ressourcen beschränkt ist, die Ihnen oder Ihren Teams gehören, reicht nur bis zu diesen Ressourcen, und ein Sperr-Eintrag mit Labels entzieht die Ressourcen, die sie tragen.

## Schreibzugriff am Agenten

Was auch immer die Seite des KI-Agenten sagt, der Agent selbst lehnt jede Änderung ab, wenn er nicht mit Schreibzugriff gestartet wurde. Seine Umgebung entscheidet:

| Variable | Standard | Was sie bewirkt |
| -------------------------------- | ------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `ONEUPTIME_AI_ALLOW_WRITES` | `false` | Erst `true` lässt den Agenten überhaupt Änderungen ausführen. Alles andere – nicht gesetzt, `false`, ein Tippfehler, `yes` – hält ihn nur lesend, und der Agent protokolliert eine Warnung bei einem Wert, der weder `true` noch `false` ist. |
| `ONEUPTIME_AI_WRITE_TARGETS` | leer | Kommagetrennte Globs der Ziele, die eine Änderung berühren darf; `*` passt auf eine beliebige Zeichenfolge, und der Abgleich unterscheidet Groß- und Kleinschreibung. Leer bedeutet jedes Ziel außer den geschützten. Ist sie gesetzt, wird eine Änderung abgelehnt, die ihre Ziele nicht nennt. |
| `ONEUPTIME_AI_PROTECTED_TARGETS` | leer | Kommagetrennte Globs der Ziele, die OneUptime AI nie ändern darf, zusätzlich zu denen, die der Agent von sich aus schützt. Ohne Unterscheidung von Groß- und Kleinschreibung verglichen. |
| `ONEUPTIME_AI_CLOUD_OPERATIONS` | leer | Nur für einen Cloud-KI-Agenten: die kommagetrennten Änderungen, die er vornehmen darf, etwa `restart-service,scale-out`. Leer: jede Änderung des Katalogs, jede mit ihrer Stufe. Ein Name, den der Agent nicht kennt, wird weggelassen, mit einer Warnung in seinem Log. |
| `ONEUPTIME_AI_CLOUD_REQUIRED_TAG` | leer | Nur für einen Cloud-KI-Agenten: ein Tag als `key=value`, etwa `oneuptime-ai=allow`. Der Agent ändert dann nur Ressourcen, die es tragen (bei Google Cloud als Label), und bei AWS erlaubt seine Schreibrolle die Änderungen nur an diesen Ressourcen. Ein Wert, der nicht `key=value` ist, lehnt jede Änderung ab. |

Setzen Sie sie in der `.env`, die der Agent mit dem Collector teilt (oder in der Umgebung seines Containers), und starten Sie ihn mit `docker compose up -d` neu. Eine Liste mit mehr als 64 Einträgen oder mit einem Eintrag länger als 256 Zeichen hält den Agenten nur lesend, bis sie korrigiert ist. Die eines Cloud-KI-Agenten kommen aus seinem Einrichtungsbefehl, so wie **Welche Änderungen die KI vornehmen darf (ihre Risikostufen gelten weiterhin)**, **Ressourcen, die die KI nie ändern darf** und das Tag unter **Weitere Felder** in **KI Probleme beheben lassen** sie festlegen: Führen Sie den Befehl erneut aus, um sie zu ändern.

Der Agent meldet diese Einstellungen mit jedem Heartbeat an OneUptime, daher lehnt OneUptime eine Korrektur außerhalb davon bereits ab, wenn OneUptime AI sie vorschlägt, und erneut, wenn jemand sie genehmigt – sie erreicht den Agenten nie als gescheiterte Korrektur. Der Agent lehnt sie ebenfalls ab, bevor er irgendetwas ausführt.

### Schreibziele pro Ressource

| Ressource | Die Ziele einer Änderung, wie `ONEUPTIME_AI_WRITE_TARGETS` sie sieht | Beispiel |
| ----------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------- |
| Docker- und Podman-Hosts | Containernamen oder -IDs, wie der Befehl sie schreibt | `web-*,api-*` |
| Docker-Swarm-Cluster | Dienstnamen (`web`, nicht `web=3`) und Knotennamen | `web_*,api_*` |
| Proxmox-Cluster | die VMID eines Gasts (`101`); ein Knotendienst als `<node>/<service>` (`pve1/pveproxy`) | `100,101,pve1/pveproxy` |
| VMware vCenter | VM- und Hostnamen oder Inventarpfade, genau wie der Befehl sie schreibt – listen Sie beide Formen auf, wenn Sie Pfade verwenden | `web-*,/DC/vm/web/*` |
| Ceph-Cluster | `osd.3` (ob der Befehl `3` oder `osd.3` schrieb), ein Pool-Name, eine PG-ID, ein Daemon-Name, ein Dienstname, `mgr.NAME`, `crash/ID` und `cluster` für clusterweite Änderungen wie `ceph osd set noout` | `osd.*,cluster` |
| Datenbankserver | `session:<id>` | `session:*` |
| Hosts | volle Unit-Namen (`nginx.service`), `pid:<pid>` für einen Prozess, `journal` für ein Aufräumen des Journals | `nginx.service,app-*` |
| Cloud-Konten | die ID der Ressource: ein ARN, eine Azure-Ressourcen-ID in Kleinbuchstaben oder ein vollständiger Google-Cloud-Ressourcenname | `arn:aws:ecs:*:123456789012:service/prod/*` |
| OpenStack-Clouds | `instance:<id>`, `host:<name>` und `agent:<id>` für das, was eine Änderung nennt, und `destination:<name>` für das Ziel einer Verschiebung. Ein Eintrag ist `project:<id>`, `host:<name>` oder `instance:<id>`, und nur diese: Alles andere hält den Agenten schreibgeschützt. Der Agent liest kurz vor einer Änderung, in welchem Projekt und auf welchem Host eine Instanz liegt |
| XCP-ng-Pools | `vm/<uuid>`, `host/<uuid>`, `pbd/<uuid>` und `schedule/<uuid>`, für das eine Objekt, das eine Änderung nennt; eine bloße UUID passt auf jedes davon | `vm/613f541c-*,host/*` |

### Was der Agent von sich aus schützt

OneUptime AI ändert nie den Agenten selbst oder das, worin er läuft, was auch immer `ONEUPTIME_AI_WRITE_TARGETS` sagt:

- **Docker, Podman und Docker Swarm:** der eigene Container des Agenten (nach Name und ID) und sein Swarm-Dienst sowie die Container der Docker-, Podman- und Docker-Swarm-Agenten von OneUptime – die Collectors, der Swarm-Inventar-Poller und ihre KI-Agenten. Bis der Agent seinen eigenen Container gefunden hat, lehnt er jede Änderung ab.
- **VMware vCenter:** die VM, die nach dem Host in `VCENTER_ENDPOINT` benannt ist (und ihr Kurzname) – normalerweise die vCenter-Appliance selbst –, über welchen Inventarpfad ein Befehl sie auch nennt. Der Agent kennt die Appliance nur unter diesem Namen: Ist `VCENTER_ENDPOINT` eine IP-Adresse (der Agent warnt dann beim Start) oder hat die VM der Appliance einen anderen Namen, tragen Sie diese VM in `ONEUPTIME_AI_PROTECTED_TARGETS` ein.
- **Datenbankserver:** die eigene Sitzung des Agenten.
- **Hosts:** jede OneUptime-Unit (`oneuptime-*`, die des Host-KI-Agenten eingeschlossen), der OpenTelemetry-Collector (`otelcol-contrib.service`, `otelcol.service`), die Docker-Engine, in der er läuft (`docker.service`, `docker.socket`, `containerd.service`), sowie der eigene Prozess des Agenten und die Prozesse über ihm.
- **Proxmox:** Der Agent kann nicht erkennen, in welchem Gast er läuft. Läuft er in einer VM oder einem Container desselben Clusters, tragen Sie diese VMID in `ONEUPTIME_AI_PROTECTED_TARGETS` ein; tun Sie dasselbe mit der VM des Agenten auf VMware.
- **OpenStack-Clouds:** Der Agent kann nicht erkennen, in welcher Instanz er läuft. Läuft er auf derselben Cloud, tragen Sie diese Instanz als `instance:<id>` in `ONEUPTIME_AI_PROTECTED_TARGETS` ein. Bei einer Cloud ist diese Liste Ihre, und sie gilt vor jeder anderen Einstellung, auch vor der Genehmigung eines Menschen.
- **XCP-ng-Pools:** Der Agent kann nicht erkennen, in welcher VM er läuft oder in welcher VM Xen Orchestra läuft. Läuft eine der beiden auf diesem Pool, tragen Sie ihre UUID in `ONEUPTIME_AI_PROTECTED_TARGETS` ein, als `vm/<uuid>` oder als bloße UUID.
- **Cloud-Konten:** alles, was sein Einrichtungsbefehl erstellt hat: bei AWS der Stack `oneuptime-ai-agent` (in einem Mitgliedskonto einer Organisation der Stack `StackSet-oneuptime-ai-agent-*`, den das StackSet der Organisation angelegt hat), sein ECS-Cluster und -Dienst sowie die Rollen `OneUptimeAiAgentTask` und `OneUptimeAiAgentWrite`; bei Azure die Ressourcengruppe `oneuptime-ai-agent` mit der Schreibidentität `oneuptime-ai-agent-write` darin; bei Google Cloud die VM oder der Cloud-Run-Dienst `oneuptime-ai-agent` und seine Dienstkonten `oneuptime-ai-agent` und `oneuptime-ai-agent-write`.

## Anmeldedaten und minimale Rechte

Der Agent verwendet nur die Anmeldedaten in seiner eigenen Umgebung und seinen Mounts – meist die des Collectors, aus derselben `.env`. Ein Job, der Anmeldedaten mitführt, wird abgelehnt: OneUptime sendet nie welche. Was auch immer die Befehlsrichtlinie erlaubt, die Ressource selbst lässt den Agenten nur tun, was diese Anmeldedaten dürfen, daher sind die Anmeldedaten die harte Grenze. Geben Sie Untersuchungen eine nur lesende Identität und Korrekturen eine getrennte mit genau den Rechten, die sie brauchen.

| Ressource | Was der Agent verwendet | Für Untersuchungen | Für Korrekturen |
| ---------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Docker, Podman, Docker Swarm | Der Socket der Engine, in den Container eingehängt (`DOCKER_HOST` überschreibt, wo er liegt) | Es gibt keinen nur lesenden Socket: Lassen Sie `ONEUPTIME_AI_ALLOW_WRITES` ungesetzt | `ONEUPTIME_AI_WRITE_TARGETS` auf die Container oder Dienste, die die KI ändern darf |
| Proxmox-Cluster | `PVE_API_TOKEN_ID` / `PVE_API_TOKEN_SECRET` (das Token des Collectors) oder `ONEUPTIME_AI_PVE_API_TOKEN_ID` / `ONEUPTIME_AI_PVE_API_TOKEN_SECRET`, wenn gesetzt; `PVE_HOST`, `PVE_NODES`, `PVE_PORT`, `PVE_VERIFY_SSL`, `PVE_CA_FILE` | Das `PVEAuditor`-Token des Collectors | Ein eigenes Token des Agenten mit `VM.PowerMgmt` (zum Beispiel die Rolle `PVEVMUser`) auf `/vms`, besser auf einem Pool oder einzelnen VMIDs; `Sys.Modify` auf einem Knoten nur, wenn die KI Knotendienste neu starten darf |
| VMware vCenter | `VCENTER_USERNAME` / `VCENTER_PASSWORD` (der Benutzer des Collectors) oder `ONEUPTIME_AI_VCENTER_USERNAME` / `ONEUPTIME_AI_VCENTER_PASSWORD`, wenn gesetzt; `VCENTER_ENDPOINT`, `VCENTER_INSECURE_SKIP_VERIFY`, `VCENTER_CA_FILE`, `GOVC_DATACENTER` | Der Benutzer des Collectors mit der Rolle **Read-Only** | Ein eigener Benutzer des Agenten mit `VirtualMachine.Interact.PowerOn`, `PowerOff`, `Reset` und `Suspend`, nur auf den Ordnern gewährt, die die KI korrigieren darf; `Host.Config.Maintenance` und Migrationsrechte nur, wenn Sie diese Korrekturen wollen |
| Ceph-Cluster | Der Keyring seines eigenen Clients, `client.oneuptime-ai`, und eine minimale `ceph.conf`, eingehängt unter `/etc/ceph` (`CEPH_CLIENT_ID`, `CEPH_CONF`, `CEPH_KEYRING`) | `mon 'allow r' mgr 'allow r' osd 'allow r'` – nie der Admin-Keyring | Die Lese-Caps plus `allow command`-Einträge für genau die Korrekturen (die README des Ceph-Agenten listet sie auf) |
| Datenbankserver | `DATABASE_USERNAME` / `DATABASE_PASSWORD` (das Login des Collectors) oder `ONEUPTIME_AI_DATABASE_USERNAME` / `ONEUPTIME_AI_DATABASE_PASSWORD`, wenn gesetzt; `DATABASE_ENDPOINT` und die TLS-Einstellungen | Das Monitoring-Login des Collectors (`pg_monitor` auf PostgreSQL) | Ein eigenes Login des Agenten, das anderen Sitzungen Signale senden darf: `pg_signal_backend` (PostgreSQL), `CONNECTION_ADMIN` (MySQL 8), `+client\|kill` (Redis-ACL), die Aktion `killop` (MongoDB) |
| Host | Nichts: Er läuft privilegiert als root in den Namespaces des Hosts | Lassen Sie `ONEUPTIME_AI_ALLOW_WRITES` ungesetzt | `ONEUPTIME_AI_WRITE_TARGETS` auf die Units, die die KI ändern darf |
| Cloud-Konten | Die Identität dessen, wo er läuft: bei AWS die Rolle seines ECS-Tasks, die nur die Schreibrolle in `ONEUPTIME_AI_AWS_WRITE_ROLE_ARN` übernehmen darf; bei Azure die eigene verwaltete Identität seiner Container App, die nur lesen darf, und die Schreibidentität in `ONEUPTIME_AI_AZURE_WRITE_IDENTITY`, die derselben Container App zugewiesen ist; bei Google Cloud das Dienstkonto, als das seine VM oder sein Cloud-Run-Dienst läuft, das nur lesen und ein Token des Schreib-Dienstkontos in `ONEUPTIME_AI_GCP_WRITE_SERVICE_ACCOUNT` anfordern darf | Nichts: OneUptime liest das Konto über seine nur lesende Verbindung | Die Rolle, die sein Einrichtungsbefehl schreibt: die Berechtigungen der eingeschalteten Änderungen und die Lesevorgänge, die sie brauchen, sonst nichts. Bei AWS übernimmt jede Änderung `OneUptimeAiAgentWrite` mit einer Sitzungsrichtlinie für genau diese eine Änderung an ihrer einen Ressource; bei Google Cloud läuft jede Änderung als `oneuptime-ai-agent-write`, mit einem Token nur für diese Änderung, das 15 Minuten gilt; bei Azure läuft jede Änderung als `oneuptime-ai-agent-write`, als die sich der Agent für diese Änderung anmeldet. Azure gibt einer verwalteten Identität kein Token, das enger oder kürzer gültig wäre als ihre Rollen, und zeitlich begrenzter Zugriff über Privileged Identity Management setzt Microsoft Entra ID P2 voraus. Darum liegt der dauerhafte Zugriff für Änderungen bei einer Identität, die der Agent nur für Änderungen nutzt, nie bei der, mit der er liest |
| OpenStack-Cloud | Für Änderungen `ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID` und `_SECRET`, ein eigenes Application Credential: [Die Anleitung](/docs/telemetry/openstack#die-credential-für-änderungen) beschreibt, wie Sie es erstellen. Für Lesezugriffe das Application Credential in `clouds.yaml`, das der Exporter des Collectors liest (`OS_CLIENT_CONFIG_FILE`, `OPENSTACK_EXPORTER_CLOUDS` oder `ONEUPTIME_AI_OPENSTACK_CLOUD` für einen anderen Eintrag), oder, wenn gesetzt, `ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID` / `ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_SECRET`, mit `OPENSTACK_AUTH_URL`; `ONEUPTIME_AI_OPENSTACK_REGION`, `ONEUPTIME_AI_OPENSTACK_INTERFACE`, `ONEUPTIME_AI_OPENSTACK_CA_FILE` |
| XCP-ng-Pool | `ONEUPTIME_AI_XO_READ_TOKEN`, ein Xen-Orchestra-Token, für jeden Lesezugriff, und `ONEUPTIME_AI_XO_WRITE_TOKEN`, ein Token eines anderen Benutzers, für Änderungen; `XO_SCHEME`, `XO_ADDRESS` und `XO_TLS_SERVER_NAME` vom Collector sowie die `xo-ca.pem` des Collectors. Nie das OpenMetrics-Secret des Collectors | Ein Benutzer, der eine Kopie der integrierten Rolle **Read only** hat und sonst nichts, nie ein Administrator: Der Agent prüft das, bevor er irgendetwas ausführt | Ein Benutzer, der eine Kopie der Rolle **VMs power state manager** hat, ergänzt um die Rechte, die die anderen Korrekturen brauchen (`vm:snapshot`, `host:enable`, `pbd:plug`, `schedule:run`, …), auf den Pools, die die KI korrigieren darf |

Die READMEs der Collectors enthalten die genauen Befehle: die `pveum`-Befehle für ein Proxmox-Token für Korrekturen ([ProxmoxAgent](https://github.com/OneUptime/oneuptime/tree/main/agents/ProxmoxAgent)), die vSphere-Rolle für Korrekturen ([VMwareAgent](https://github.com/OneUptime/oneuptime/tree/main/agents/VMwareAgent)), die Ceph-Caps zum Lesen und für Korrekturen ([CephAgent](https://github.com/OneUptime/oneuptime/tree/main/agents/CephAgent)), die Datenbank-Grants pro Engine ([DatabaseAgent](https://github.com/OneUptime/oneuptime/tree/main/agents/DatabaseAgent)) und die Xen-Orchestra-Rollen und -Rechte für das Lese- und das Korrektur-Token ([XcpNgAgent](https://github.com/OneUptime/oneuptime/tree/main/agents/XcpNgAgent)). Die Rolle eines Cloud-KI-Agenten schreibt sein Einrichtungsbefehl: Schalten Sie eine Änderung aus und führen Sie den Befehl erneut aus, dann verlassen ihre Berechtigungen die Rolle.

## Sicherheitsmodell

### Drei Durchsetzungspunkte

Jeder Befehl ist eine Argumentliste, nie eine Shell-Zeile, und dieselbe Befehlsrichtlinie – eine Kopie in OneUptime, eine byteidentische Kopie im Agenten – entscheidet an drei Punkten über seine Stufe:

1. **Die Tools von OneUptime AI.** Das Untersuchungstool lehnt alles außer einem Read ab; die Korrektur-Tools lehnen Denied-Befehle ab, wenden den Modus, die Zulassungsliste und den gemeldeten Schreibzugriff des Agenten an und schicken eine Änderung, die einen Menschen braucht, zur Genehmigung.
2. **Wenn OneUptime ihn einreiht.** Jeder Befehl wird erneut geprüft: **KI aktivieren** muss noch eingeschaltet sein (und wird erneut gelesen, wenn der Agent den Befehl abholt), ein Denied-Befehl wird abgelehnt, eine Untersuchung darf nur Reads einreihen, die Ressource muss zu diesem Projekt gehören und ihr Agent online sein, der Schalter für Untersuchung oder Korrektur muss eingeschaltet sein, der Job darf keine Anmeldedaten mitführen, und eine Änderung muss zum gemeldeten Schreibzugriff des Agenten passen. Ein Projekt darf höchstens 240 Untersuchungsbefehle, 30 Korrekturbefehle und 60 Cloud-Probeläufe pro Stunde einreihen.
3. **Auf dem Agenten, bevor etwas läuft.** Der Agent lehnt einen Job ab, der kein KI-Befehl für seine eigene Ressource ist (die Identität, mit der er sich registriert hat, und ihre OneUptime-ID), ein Programm, das seine Ressource nicht ausführt, einen Befehl, den seine eigene Richtlinie verweigert oder höher einstuft als die Stufe, die OneUptime gesendet hat, alles außer einem Read in einer Untersuchung und eine Änderung, solange `ONEUPTIME_AI_ALLOW_WRITES` nicht `true` ist oder außerhalb seiner Schreibziele.

### Wie ein Befehl läuft

- Ein Programm, als Argumentliste, nie über eine Shell: Pipes, Umleitungen, `;`, `&&` und `$(…)` werden abgelehnt, bevor etwas läuft, ebenso `sudo`.
- Eine Umgebung, die für diesen einen Befehl gebaut wird: Nichts vom Agenten selbst – nicht sein Ingestion-Schlüssel, nicht seine Proxy-Einstellungen – erreicht das Programm, und `docker`, `govc` und `ceph` bekommen für diesen einen Befehl ein privates, leeres Home-Verzeichnis unter `/tmp`. Die `docker`-CLI bekommt ein leeres privates `DOCKER_CONFIG`, sodass weder ein Kontext noch ein Credential-Helper ändern kann, wohin sie zeigt; `govc` bekommt seine Anmeldedaten in seiner Umgebung, nie in seiner Befehlszeile; `ceph` bekommt die eigenen `--conf`, `--keyring` und `--id` des Agenten, und ein Befehl darf keine anderen wählen.
- Ein Zeitlimit (höchstens 2 Minuten), nach dem das Programm beendet wird; Ausgabe auf 50 KB begrenzt.
- Geheimnisse in der Ausgabe – Umgebungswerte in `docker inspect`, cloud-init-Passwörter von Proxmox, `user_data` von OpenStack, die cloud-init-Daten einer XCP-ng-VM, Schlüssel, Tokens und Passwörter in Logs und Befehlszeilen – werden auf dem Agenten maskiert, bevor die Ausgabe ihn verlässt, und erneut von OneUptime, bevor sie gespeichert oder dem Modell gezeigt wird.
- Die Container laufen mit einem schreibgeschützten Root-Dateisystem. Die KI-Agenten für Proxmox, VMware, Ceph, XCP-ng und Datenbanken laufen als UID 1000 ohne Capabilities. Der OpenStack-KI-Agent läuft als Eigentümer von `clouds.yaml` (`OPENSTACK_EXPORTER_USER`), ebenfalls ohne.
- Ein Cloud-KI-Agent startet überhaupt kein Programm: `cloud` nennt eine Operation seines Katalogs, die der Agent als den einen API-Aufruf ausführt, dem sie entspricht, mit den Anmeldedaten dessen, wo er läuft. Die Lesevorgänge laufen auf OneUptime, über die nur lesende Verbindung des Kontos.

### Der Docker-Socket und der Host-KI-Agent sind root auf dem Host

Machen Sie sich klar, was zwei dieser Agenten in der Hand haben:

- **Der Socket von Docker und Podman ist root auf dem Host.** Wer mit ihm sprechen kann, kann einen privilegierten Container starten, der das Dateisystem des Hosts einhängt. Ihn schreibgeschützt einzuhängen (`:ro`), ändert daran nichts: Ein Prozess kann sich trotzdem mit einem Socket auf einem schreibgeschützten Mount verbinden, und jeder API-Aufruf geht durch. Auf einem Docker-Swarm-Manager steuert der Socket den ganzen Swarm. Die KI-Agenten für Docker, Podman und Docker Swarm laufen als root, weil der Socket root gehört.
- **Der Host-KI-Agent ist root auf dem Host.** Er läuft privilegiert, als root, im PID-Namespace des Hosts und wechselt für jeden Befehl in die Namespaces des Hosts.

Für keinen von beiden gibt es feiner abgestufte Anmeldedaten, daher sind für diese vier Agenten die Befehlsrichtlinie, `ONEUPTIME_AI_ALLOW_WRITES` und `ONEUPTIME_AI_WRITE_TARGETS` die Grenze – nicht das Konto. Die Richtlinie führt nie `exec`, `run`, `rm`, `prune`, eine Shell oder ein Programm außerhalb ihrer Liste aus, und der Agent ändert nie sich selbst oder seinen Collector. Ist das mehr Vertrauen, als Sie ihm schenken wollen, lassen Sie `ONEUPTIME_AI_ALLOW_WRITES` ungesetzt (Untersuchungen funktionieren weiterhin), oder betreiben Sie den Agenten auf diesem Host nicht.

### Was OneUptime nie sendet

OneUptime sendet einem Agenten einen Befehl – das Programm, seine Argumente und seine Stufe – und sonst nichts. Es sendet nie ein Passwort, ein Token, einen Schlüssel oder eine Verbindungseinstellung; ein Job, der so etwas mitführt, wird abgelehnt, wenn er eingereiht wird, wenn der Agent ihn abholt, und vom Agenten selbst. Der eigene Schlüssel des Agenten wird bei der Registrierung erzeugt, und nur sein Hash wird gespeichert. Die API von OneUptime zeigt einen Agenten nur Personen, die seine Ressource lesen dürfen.

## Fehlerbehebung

### Logs und Status

Beginnen Sie mit dem Log des Agenten, dann mit seinem Status. Jeder Agent antwortet auf Port `3877` (der Kubernetes-KI-Agent verwendet 3876, sodass beide auf einer Maschine laufen können), nur auf `127.0.0.1` seines eigenen Netzwerks (`ONEUPTIME_AI_AGENT_HEALTH_HOST=0.0.0.0` stellt ihn auf jeder Schnittstelle bereit, um den Port zu veröffentlichen), mit `/status/live`, `/status/ready` (keiner von beiden wartet auf OneUptime) und `/status` – ob er sich registriert hat, die Ressource, die er bedient, sein letzter Heartbeat und Fehler, ob er die Ressource erreichen kann und warum nicht, und ob Ihr OneUptime zu alt für ihn ist:

```bash
docker logs --tail 100 oneuptime-docker-ai-agent
docker exec oneuptime-docker-ai-agent wget -qO- http://127.0.0.1:3877/status
```

Verwenden Sie den Containernamen Ihrer Ressource: `oneuptime-docker-ai-agent`, `oneuptime-podman-ai-agent` (mit `podman` statt `docker`), `oneuptime-docker-swarm-ai-agent`, `oneuptime-openstack-ai-agent`, `oneuptime-proxmox-ai-agent`, `oneuptime-vmware-ai-agent`, `oneuptime-ceph-ai-agent`, `oneuptime-xcp-ng-ai-agent`, `oneuptime-host-ai-agent`. Der Dienst des Datenbank-Agenten hat keinen festen Containernamen, verwenden Sie daher `docker compose logs --tail=100 oneuptime-database-ai-agent` und `docker compose exec oneuptime-database-ai-agent wget -qO- http://127.0.0.1:3877/status` in `/opt/oneuptime-database-agent`. Der Host-KI-Agent verwendet das Netzwerk des Hosts, daher funktioniert `curl -s http://127.0.0.1:3877/status` direkt auf dem Host.

Ein Cloud-KI-Agent läuft in seiner Cloud, ohne Container, in dem man `exec` ausführen könnte: Lesen Sie sein Log in der Shell der Cloud mit `aws logs tail /oneuptime/oneuptime-ai-agent --since 30m`, `az containerapp logs show --name oneuptime-ai-agent --resource-group oneuptime-ai-agent --tail 100` (auf seiner eigenen VM: `az vm run-command invoke --name oneuptime-ai-agent --resource-group oneuptime-ai-agent --command-id RunShellScript --scripts "docker logs --tail 100 oneuptime-ai-agent" --query "value[0].message" --output tsv`) oder `gcloud logging read 'resource.type="gce_instance" AND jsonPayload.container.name="/oneuptime-ai-agent"' --freshness 30m --limit 100 --format "value(jsonPayload.data)"` (auf Cloud Run: `gcloud run services logs read oneuptime-ai-agent --region "$(gcloud run services list --filter "metadata.name=oneuptime-ai-agent" --format "value(region)" | head -1)" --limit 100`), und seinen Status auf der Seite **KI-Agent** des Kontos, die denselben Befehl zeigt.

Eine fehlende Einstellung bringt den Agenten nicht zum Absturz: Er bleibt aktiv und gesund, sagt in seinem Log und unter `/status`, was fehlt, und tut sonst nichts, sodass der Container nie in einer Schleife neu startet.

### Häufige Fehler

| Was Sie sehen | Was zu tun ist |
| ------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `ONEUPTIME_AI_AGENT_RESOURCE_TYPE is not set` (oder eine andere erforderliche Einstellung) | Setzen Sie sie in der `.env`, die der Agent mit dem Collector teilt, dann `docker compose up -d`. |
| `This OneUptime server does not have the resource AI agent API` | Aktualisieren Sie OneUptime oder verwenden Sie die Version des Agenten-Images, die zu Ihrem Server passt. Der Agent prüft alle 5 Minuten erneut. |
| `OneUptime refused the agent's API key` | Verwenden Sie einen Telemetrie-Ingestion-Schlüssel des Projekts, der nicht angeheftet ist. |
| `OneUptime refused the agent's key (ONEUPTIME_AI_AGENT_KEY)` | Der Schlüssel des Cloud-KI-Agenten wurde durch einen neueren ersetzt, mit **Agent zurücksetzen** (im Menü **⋯** auf der Seite **KI-Agent** des Kontos) widerrufen oder nicht innerhalb eines Tages nach seiner Erstellung verwendet: Führen Sie seinen Einrichtungsbefehl erneut aus, über **Ändern** auf dieser Seite. |
| `OneUptime refused the project's telemetry ingestion key for this Cloud AI agent` | Ein Agent, der vor seinem Schlüssel eingerichtet wurde, verbindet sich noch mit dem Ingestion-Schlüssel: Führen Sie seinen Einrichtungsbefehl erneut aus, und stoppen Sie den alten Agenten. |
| `OneUptime refused the registration: …` | Lesen Sie den Rest der Zeile: ein unbekannter Ressourcentyp, eine leere oder zu lange Identität, eine `DATABASE_SERVER_ID` eines anderen Projekts oder das Agentenlimit des Projekts. Ein Cloud-KI-Agent wird außerdem in einem Konto abgelehnt, das keine Verbindung des Projekts liest, oder in einem anderen Konto als dem seines Befehls. |
| `Waiting for this …'s previous AI agent to go offline` | Der alte Container hat sich nicht abgemeldet (ein Absturz oder ein Kill), daher übernimmt der neue, sobald der alte 40 Sekunden lang nichts gesendet hat. Dauert es länger, verwendet ein anderer Agent diese Identität. |
| Eine Warnung, dass der Name der Standardname des Collectors ist | Geben Sie der Ressource am Collector und am Agenten einen eindeutigen Namen. |
| `The agent cannot reach this … right now` | Prüfen Sie den Socket-Mount, die Adresse, die Anmeldedaten oder den Keyring, die die Meldung nennt. Die Seite des KI-Agenten zeigt denselben Grund. |
| `Refused by the …: … this agent is read-only` | Setzen Sie `ONEUPTIME_AI_ALLOW_WRITES=true` und `ONEUPTIME_AI_FIXES` auf einen anderen Modus als `off`, und starten Sie den Agenten neu. |
| `ONEUPTIME_AI_FIXES="…" is not one of …, so AI fixes stay off` | Verwenden Sie `off`, `ask-for-approval`, `automatic` oder `bypass-approval` (und `true` oder `false` für `ONEUPTIME_AI_INVESTIGATION`); bis dahin bleibt diese Einstellung aus. |
| `ONEUPTIME_AI_FIXES=…, but … is not "true": the agent stays read-only` | Setzen Sie zusätzlich `ONEUPTIME_AI_ALLOW_WRITES=true` oder `ONEUPTIME_AI_FIXES=off`. |
| Ein abgelehntes Speichern, weil der Agent festlegt, was OneUptime AI tun darf | Der Agent legt Untersuchung und Korrekturen fest: Ändern Sie sie dort, wo er läuft. **Ändern** auf der Seite des KI-Agenten zeigt die Zeilen für jede Option. |
| Eine Korrektur, die als `outside the targets` abgelehnt wurde oder weil der Agent ein Ziel schützt (`protects`) | Passen Sie `ONEUPTIME_AI_WRITE_TARGETS` oder `ONEUPTIME_AI_PROTECTED_TARGETS` an, oder überlassen Sie diese Änderung einem Menschen. |
| `OneUptime sent … as …, but this agent's policy reads it as …` | Der Agent und OneUptime laufen in verschiedenen Versionen: Verwenden Sie die Version des Agenten-Images, die zu Ihrem Server passt. |
| `pipes and redirects are not supported; run one command` | Erwartet: Befehle laufen nie über eine Shell. Die Ablehnung sagt OneUptime AI, jeweils einen Befehl auszuführen. |
| `Killed (timeout …)` | Die Ressource hat nicht rechtzeitig geantwortet; ganz ohne Ausgabe kann der Agent sie nicht erreichen – prüfen Sie das Netzwerk zwischen beiden. Eine Änderung kann trotzdem noch ausgeführt werden: Die Meldung sagt, wie Sie das prüfen. |
| Ein Fehler von Proxmox, vCenter, Ceph oder der Datenbank, dass ein Recht, eine Rolle oder eine Cap fehlt | Die Anmeldedaten sind die harte Grenze: Gewähren Sie, was die Meldung nennt (siehe [Anmeldedaten und minimale Rechte](#anmeldedaten-und-minimale-rechte)), oder überlassen Sie diese Änderung einem Menschen. |
| Der Agent eines XCP-ng-Pools führt nichts aus, weil sein Lese-Token einem Xen-Orchestra-Administrator gehört (`belongs to a Xen Orchestra administrator`) oder einem Benutzer, dessen Rollen Änderungen erlauben | Geben Sie dem Benutzer des Tokens eine Kopie der integrierten Rolle **Read only** und sonst nichts. Korrekturen verwenden `ONEUPTIME_AI_XO_WRITE_TOKEN`, ein Token eines anderen Benutzers. |
| Der Agent eines XCP-ng-Pools erreicht Xen Orchestra nicht, weil das Zertifikat keine Adresse nennt (`the certificate names no address`) | Xen Orchestra verwendet das Zertifikat, das es für sich selbst erzeugt hat und das kein TLS-Client prüfen kann, ob festgelegt oder nicht: Geben Sie ihm eines, das seine Adresse nennt ([Das Zertifikat von Xen Orchestra](/docs/telemetry/xcp-ng#das-zertifikat-von-xen-orchestra)), und führen Sie das `install.sh` des XCP-ng-Agenten erneut aus. |
| `The Cloud AI agent could not check its cloud: …` | Seine Rolle, seine verwaltete Identität oder sein Dienstkonto fehlt oder hat eine Berechtigung nicht, oder er erreicht die APIs seiner Cloud nicht: Führen Sie den Einrichtungsbefehl von der Seite des Kontos aus erneut aus. |
| `The agent could not ask … to sign in as the write …` | Bei Azure ist die Schreibidentität `oneuptime-ai-agent-write` dort, wo der Agent läuft, nicht zugewiesen oder gelöscht; bei Google Cloud darf das eigene Dienstkonto des Agenten noch kein Token von `oneuptime-ai-agent-write` anfordern, was eine neue Berechtigung erst nach ein bis zwei Minuten erlaubt, oder das Konto ist gelöscht. Führen Sie den Einrichtungsbefehl über **Ändern** auf der Seite **KI-Agent** des Kontos erneut aus. |
| `cloud … is not one of the changes this agent may make` | Schalten Sie die Änderung unter **Weitere Felder** in **KI Probleme beheben lassen** ein und führen Sie den Befehl erneut aus: Er gibt der Rolle des Agenten auch die Berechtigungen dieser Änderung. |
| `the agent only changes resources that carry the …` | Versehen Sie die Ressource mit dem Tag `oneuptime-ai=allow` (bei Google Cloud ein Label), oder richten Sie den Agenten ohne das Tag neu ein. |

Die READMEs der Agenten für [Proxmox](https://github.com/OneUptime/oneuptime/tree/main/agents/ProxmoxAgent), [VMware](https://github.com/OneUptime/oneuptime/tree/main/agents/VMwareAgent), [Ceph](https://github.com/OneUptime/oneuptime/tree/main/agents/CephAgent), [XCP-ng](https://github.com/OneUptime/oneuptime/tree/main/agents/XcpNgAgent) und [Datenbanken](https://github.com/OneUptime/oneuptime/tree/main/agents/DatabaseAgent) sowie die des [Host-KI-Agenten](https://github.com/OneUptime/oneuptime/tree/main/agents/HostAIAgent) haben eine Tabelle zur Fehlerbehebung für ihre eigenen Verbindungsfehler.

## Was nicht abgedeckt ist

Kubernetes-Cluster verwenden den Kubernetes-KI-Agenten. Ein Cloud-KI-Agent bedient ein AWS-Konto, ein Azure-Abonnement oder ein Google-Cloud-Projekt. Eine AWS Organization erhält mit einem Befehl einen in jedem ihrer Konten (siehe [In einem Cloud-Konto](#in-einem-cloud-konto)), aber eine Verbindung, die einen Azure-Mandanten oder eine Google-Cloud-Organisation liest, braucht einen Agenten in jedem Abonnement oder Projekt, das die KI korrigieren soll. Ein Pull Request für den Code, der eine Ressource deklariert, wird nur eröffnet, wenn eine Person darum bittet, in einem mit Code verbundenen Repository und nur für eine Änderung, die der Code deklariert: Ein Neustart oder ein Reboot hinterlässt nichts, was das nächste Apply rückgängig machen könnte. IoT-Flotten und Netzwerkgeräte haben keinen KI-Agenten: Auf sie einzuwirken, erfordert Geräte-Anmeldedaten, die OneUptime AI nur über einen Runner verwendet, den Sie betreiben.

## Nächste Schritte

:::cards
- [AI SRE](/docs/ai/ai-sre): Was OneUptime AI mit einem Vorfall macht und wie über Korrekturen entschieden wird.
- [Docker-Agent](/docs/telemetry/docker-host): Installieren Sie den Collector, neben dem der Docker-KI-Agent läuft.
- [Host-OpenTelemetry-Collector](/docs/telemetry/host-otel-collector): Melden Sie einen Linux-Host, und fügen Sie dann den Host-KI-Agenten hinzu.
- [Ein Cloud-Konto verbinden](/docs/telemetry/cloud-accounts): Verbinden Sie das Konto, das ein Cloud-KI-Agent bedient, und lassen Sie die KI dann darin Probleme beheben.
:::
