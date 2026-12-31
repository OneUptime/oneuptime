# Proxmox-agent

De OneUptime Proxmox-agent monitort een Proxmox VE-cluster: de nodes, QEMU-VM's, LXC-containers, opslag, HA-status, back-updekking en replicatie. Hij leest het cluster via de Proxmox VE-API met een alleen-lezen token en stuurt wat hij vindt naar OneUptime, waar het cluster verschijnt met zijn nodes, gasten en opslag. Op Proxmox VE 9 en later kunnen de nodes hun eigen metrics ook zelf pushen, zonder iets te installeren. [Proxmox-monitoren](/docs/monitor/proxmox-monitor) waarschuwen op basis van wat er binnenkomt.

:::cards
- [Kiezen hoe je verbindt](#kiezen-hoe-je-verbindt): De agent, of de eigen push van Proxmox VE 9.
- [De agent installeren](#de-agent-installeren): Een API-token, daarna het installatiescript of Docker Compose.
- [Back-upresultaten](#de-meldingen-van-proxmox-ve-versturen): De eigen meldingen van Proxmox VE, verstuurd met twee commando's.
- [Native push](#alternatief-zonder-installatie-native-opentelemetry-push-van-proxmox-ve-9): Proxmox VE 9 stuurt zijn metrics zelf.
- [Problemen oplossen](#problemen-oplossen): Een diagnosescript, en de gebruikelijke problemen.
:::

## Hoe het werkt

De agent is een set containers die je met Docker Compose op één machine draait: [prometheus-pve-exporter](https://github.com/prometheus-pve/prometheus-pve-exporter) leest de Proxmox VE-API op poort 8006, een OpenTelemetry Collector scrapet de exporter elke 30 seconden en stempelt elke metric met de naam van je cluster, en met de Proxmox-AI-agent kan OneUptime AI het cluster lezen tijdens een onderzoek. De native push van Proxmox VE 9 stuurt in plaats daarvan de metrics van elke node rechtstreeks naar OneUptime.

```mermaid title="Twee manieren om een cluster in OneUptime te krijgen"
flowchart TB
    api["Proxmox VE-API<br/>(poort 8006)"]
    nodes["Elke node,<br/>Proxmox VE 9+"]
    exporter["pve-exporter"] -->|"leest met een<br/>PVEAuditor-token"| api
    collector["Collector"] -->|"scrapet elke<br/>30 seconden"| exporter
    collector -->|"OTLP"| oneuptime["OneUptime"]
    nodes -->|"native push,<br/>geen agent"| oneuptime
```

Het cluster registreert zich met zijn eerste gegevens, onder de naam die de agent als `proxmox.cluster.name` op elke metric stempelt.

## Kiezen hoe je verbindt

| | De agent | Native push |
| --- | --- | --- |
| Proxmox VE | Elke ondersteunde versie | 9.0 of later |
| Te installeren | Docker Compose op één machine | Niets: een metricserver in de Proxmox-webinterface |
| Nodes, gasten en opslag | Ja | Ja |
| HA-status, opstarten bij boot, back-updekking en replicatie | Ja | Nee |
| Back-upresultaten, geïsoleerde nodes en mislukte replicatie, uit de meldingen van Proxmox VE (8.3 of later) | Ja | Ja |
| Proxmox-AI-agent | Ja | Nee |

De sjablonen **HA Resource in Error State**, **Guest Down**, **Guest Not Backed Up**, **Backup Running Too Long** en **Replication Failing** hebben de agent nodig. Gebruik voor een cluster het een of het ander: beide draaien meldt elke resource twee keer.

## Voordat je begint

- Docker Engine 20.10 of later met de Docker Compose v2-plugin, op een machine die de Proxmox VE-API van elke node op poort 8006 kan bereiken.
- Een rootshell op een willekeurige Proxmox VE-node, of de Proxmox-webinterface, om een API-token aan te maken.
- Een ingestiesleutel. Maak er een aan onder **Projectinstellingen → Telemetrie & APM → Ingestiesleutels** en kopieer de waarde.
- Uitgaand HTTPS van die machine naar je OneUptime-URL.

### Waar je de agent draait

De agent bevraagt de Proxmox VE-API via het netwerk, dus hij hoeft niet op een clusternode te staan, en dat moet hij ook niet: draai hem op een machine die een node-uitval overleeft (een kleine monitoring-VM op aparte hardware, een beheerhost of een VM die Proxmox HA op een andere node herstart). Hij leest het cluster uit `PVE_HOST` en, als die node uitvalt, uit de volgende node in `PVE_NODES`, dus hij heeft geen virtueel IP nodig (zie [Als een node uitvalt](#als-een-node-uitvalt)). In `PVE_NODES` staat elke node op zijn eigen adres, nooit een virtueel IP (zie [Wat de agent verzamelt](#wat-de-agent-verzamelt)). De enige uitzondering is de optionele journald-logpipeline, die op een Proxmox VE-node moet draaien (zie [Proxmox-servicelogs versturen](#optioneel-proxmox-servicelogs-versturen)).

## De agent installeren

:::steps
### Een alleen-lezen API-token aanmaken

De agent leest het cluster met een API-token dat de rol **PVEAuditor** heeft, die kan lezen en verder niets.

:::tabs
@tab Shell
Als root op een willekeurige Proxmox VE-node:

```bash
pveum user add monitoring@pam
pveum acl modify / --roles PVEAuditor --users monitoring@pam
pveum user token add monitoring@pam oneuptime --privsep 1
pveum acl modify / --roles PVEAuditor --tokens 'monitoring@pam!oneuptime'
```

Het eerste commando mislukt alleen, onschadelijk, als `monitoring@pam` al bestaat: API-tokens hebben een eigen secret, dus de gebruiker heeft geen wachtwoord of systeemaccount nodig. `pveum user token add` drukt het secret van het token één keer af; de token-ID is `monitoring@pam!oneuptime`.
@tab Proxmox-webinterface
1. Ga naar *Datacenter → Permissions → API Tokens* en klik op **Add**.
2. Kies (of maak) een gebruiker, geef het token een ID zoals `oneuptime`, en laat **Privilege Separation** aangevinkt.
3. Kopieer de token-ID (`user@realm!tokenname`) en het secret: het secret wordt maar één keer getoond.
4. Voeg onder *Datacenter → Permissions* de rol **PVEAuditor** twee keer toe op pad `/`: één keer als **API Token Permission** voor het token, en één keer als **User Permission** voor de gebruiker ervan.
:::

De rol hoort zowel op de gebruiker als op het token, omdat een token met privilege separation alleen de rechten krijgt die zijn gebruiker ook heeft. Hij moet op het rootpad `/` staan, omdat de exporter elk node-, gast- en opslagobject leest: een smaller pad verbergt de rest van het cluster en mislukt met `401`/`403 Permission check failed (/, Sys.Audit)`.

### De agent installeren en starten

Elke OneUptime serveert het installatiescript en de bestanden van de agent voor zijn eigen release: de opdrachten hieronder downloaden ze van `https://oneuptime.com`, dus vervang dat adres bij een zelf gehoste OneUptime door je URL. Het installatiescript wordt eerst als `install.sh` opgeslagen, zodat je het kunt lezen voordat je het uitvoert.

:::tabs
@tab install.sh
Download het installatiescript en voer het uit op de machine die de agent gaat hosten:

```bash
curl -fsSL https://oneuptime.com/install/proxmox-agent -o install.sh
bash install.sh
```

Het script vraagt naar je OneUptime-URL, de ingestiesleutel, een naam voor het cluster, de Proxmox VE-API-host, of de meegeleverde exporter moet draaien, de token-ID en het secret, en het adres van elke node (het biedt de eigen lijst van het cluster aan zodra het de token heeft) — en of de [AI-agent](#ai-agent) correcties mag toepassen, en zo ja naar een eigen token daarvoor en de gasten die hij nooit mag wijzigen. Het installeert naar `/opt/oneuptime-proxmox-agent`, schrijft een `.env`-bestand met `0600` en start de agent met Docker Compose. Voer je het script opnieuw uit, dan hergebruikt het alles in die `.env` in plaats van opnieuw te vragen; zo [upgrade je de agent](#de-agent-upgraden).
@tab Docker Compose
Download `docker-compose.yml` en `otel-collector-config.yaml` van je OneUptime naar een nieuwe map:

```bash
mkdir oneuptime-proxmox-agent && cd oneuptime-proxmox-agent
curl -fsSLO https://oneuptime.com/install/proxmox-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/proxmox-agent/otel-collector-config.yaml
```

Maak er een `.env`-bestand naast. Dat bevat het secret van het token, dus houd het privé met `chmod 600 .env`:

```bash title=".env"
ONEUPTIME_URL=YOUR_ONEUPTIME_URL
ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
PROXMOX_CLUSTER_NAME=my-proxmox-cluster
PVE_HOST=192.168.1.10
PVE_NODES=[192.168.1.10,192.168.1.11,192.168.1.12]
PVE_API_TOKEN_ID=monitoring@pam!oneuptime
PVE_API_TOKEN_SECRET=your-token-secret
COMPOSE_PROFILES=pve-exporter
PROXMOX_AGENT_CONTAINER_NAME=oneuptime-proxmox-agent
PROXMOX_PVE_API_FAILOVER_CONTAINER_NAME=oneuptime-pve-api-failover
PROXMOX_PVE_EXPORTER_CONTAINER_NAME=oneuptime-pve-exporter
PROXMOX_AI_AGENT_CONTAINER_NAME=oneuptime-proxmox-ai-agent
```

`PVE_NODES` bevat elke node op zijn eigen adres, tussen vierkante haken, en `COMPOSE_PROFILES=pve-exporter` start ook de meegeleverde exporter. Start de agent:

```bash
docker compose up -d
```
:::

Draai je al prometheus-pve-exporter? Antwoord **n** als het script vraagt of de meegeleverde moet draaien, of haal `COMPOSE_PROFILES` uit `.env`, en wijs de agent naar de jouwe (`host:port`, geen schema, een adres dat de container van de agent kan bereiken: `localhost` is de container zelf). Houd `PVE_API_TOKEN_ID` en `PVE_API_TOKEN_SECRET` als je de [AI-agent](#ai-agent) gebruikt, die de API met dat token aanroept:

```bash
PVE_EXPORTER_URL=your-exporter-host:9221
```

### Controleren of de agent draait

```bash
docker compose ps
docker logs -f oneuptime-proxmox-agent
```

`docker compose ps` toont de collector (`oneuptime-proxmox-agent`), de node-failover (`oneuptime-pve-api-failover`), de meegeleverde exporter (`oneuptime-pve-exporter`, tenzij je je eigen gebruikt) en de AI-agent (`oneuptime-proxmox-ai-agent`). De logs van de collector horen deze regel te tonen zodra hij is gestart:

```text
Everything is ready. Begin running and processing data.
```

### Het cluster vinden in OneUptime

Open **Producten → Infrastructuur → Proxmox → Alle clusters**. Het cluster verschijnt ongeveer een minuut na de eerste scrape onder zijn `PROXMOX_CLUSTER_NAME`, met zijn nodes, gasten en opslag. Zijn pagina **Topologie** tekent ze op één kaart: zie [Topologie](/docs/telemetry/topology#de-eigen-kaart-van-een-resource-openen).
:::

## Omgevingsvariabelen

Het installatiescript schrijft deze naar `/opt/oneuptime-proxmox-agent/.env`; een Docker Compose-installatie leest ze uit de `.env` naast `docker-compose.yml`. Voer na het wijzigen van een waarde `docker compose up -d` uit in die map.

| Variabele | Vereist | Beschrijving |
| --- | --- | --- |
| `ONEUPTIME_URL` | Ja | Je OneUptime-URL, zoals `https://oneuptime.com` of je zelf-gehoste instantie. Gebruik `http://` en de poort als de instantie alleen HTTP spreekt. |
| `ONEUPTIME_INGESTION_KEY` | Ja | De ingestiesleutel uit **Projectinstellingen → Telemetrie & APM → Ingestiesleutels**. |
| `PROXMOX_CLUSTER_NAME` | Ja | De naam van het cluster in OneUptime, op elke metric gestempeld als het resource-attribuut `proxmox.cluster.name`. Houd hem stabiel: een latere wijziging registreert een tweede cluster. Standaard `proxmox-cluster`. |
| `PVE_HOST` | Ja | De node met de Proxmox VE-API waaruit de exporter het cluster leest en die de AI-agent bevraagt, zoals `192.168.1.10`. Zolang die API niet antwoordt, gebruiken beide de volgende node in `PVE_NODES` die wel antwoordt. |
| `PVE_NODES` | Op een cluster | Het eigen API-adres van elke node, kommagescheiden tussen vierkante haken, zoals `[192.168.1.10,192.168.1.11,192.168.1.12]`. De exporter leest starten bij opstarten, replicatie en het abonnement alleen voor de node die hij bevraagt, dus elke node wordt om de beurt bevraagd, en de agent leest het cluster uit de volgende daarvan als `PVE_HOST` uitvalt. Standaard alleen `PVE_HOST`, wat genoeg is voor één node. |
| `PVE_EXPORTER_URL` | Nee | Het adres (`host:port`, geen schema) van prometheus-pve-exporter. Standaard de meegeleverde exporter, `pve-exporter:9221`. |
| `PVE_API_TOKEN_ID` | Meegeleverde exporter of AI-agent | De volledige ID van het Proxmox-API-token, zoals `monitoring@pam!oneuptime`. De AI-agent leest de API daarmee, tenzij hij een eigen token heeft (`ONEUPTIME_AI_PVE_API_TOKEN_ID` / `ONEUPTIME_AI_PVE_API_TOKEN_SECRET`). |
| `PVE_API_TOKEN_SECRET` | Meegeleverde exporter of AI-agent | Het secret van het Proxmox-API-token. |
| `PVE_VERIFY_SSL` | Nee | Het TLS-certificaat van de Proxmox-API verifiëren (de exporter en de AI-agent). Standaard `false`, omdat Proxmox met zelfondertekende certificaten wordt geleverd. |
| `COMPOSE_PROFILES` | Nee | Stel in op `pve-exporter` om de meegeleverde exportercontainer te starten. |
| `PROXMOX_AGENT_CONTAINER_NAME` | Nee | De containernaam van de collector. Standaard `oneuptime-proxmox-agent`. De agent van een tweede cluster op dezelfde machine heeft eigen namen nodig: zie [Meerdere clusters bewaken](#meerdere-clusters-bewaken). Het installatiescript noemt de containers van een nieuwe agent naar zijn map, tenzij je ze instelt, en behoudt ze wanneer je het script opnieuw uitvoert. |
| `PROXMOX_PVE_API_FAILOVER_CONTAINER_NAME` | Nee | De containernaam van de API-failover-sidecar. Standaard `oneuptime-pve-api-failover`, en voor een tweede agent een naam naast die van zijn collector, zoals `oneuptime-pve-api-failover-cluster2`. |
| `PROXMOX_PVE_EXPORTER_CONTAINER_NAME` | Nee | De containernaam van de meegeleverde exporter. Standaard `oneuptime-pve-exporter`, en voor een tweede agent een naam naast die van zijn collector, zoals `oneuptime-pve-exporter-cluster2`. |
| `PROXMOX_AI_AGENT_CONTAINER_NAME` | Nee | De containernaam van de AI-agent. Standaard `oneuptime-proxmox-ai-agent`, en voor een tweede agent een naam naast die van zijn collector, zoals `oneuptime-proxmox-ai-agent-cluster2`. |

## Wat de agent verzamelt

De collector scrapet de exporter elke 30 seconden: zijn clustercollectors één keer, op `PVE_HOST` (of op de node waaruit hij het cluster leest zolang `PVE_HOST` uitgevallen is), en zijn nodecollectors één keer voor elke node in `PVE_NODES`. Elke node beantwoordt de clustercollectors, waaronder het standaard ingeschakelde `backup-info`, voor het hele cluster. De nodecollectors (`config`, voor starten bij opstarten, en `replication`) lezen alleen de node die de exporter bevraagt, dus een node die in `PVE_NODES` ontbreekt, stuurt noch de vlaggen voor starten bij opstarten van zijn gasten, die **Guest Down** nodig heeft, noch zijn replicatiejobs. Elke serie draagt een label `id` dat de resource benoemt: `node/<name>`, `qemu/<vmid>`, `lxc/<vmid>` of `storage/<node>/<storage>`.

| Categorie | Metrics |
| --- | --- |
| Beschikbaarheid | `pve_up`, `pve_uptime_seconds` |
| Node | `pve_node_info`, `pve_cpu_usage_ratio`, `pve_cpu_usage_limit`, `pve_memory_usage_bytes`, `pve_memory_size_bytes` |
| Gast (VM of LXC) | `pve_guest_info`, en CPU-, geheugen- en netwerkseries op de ID's `qemu/*` en `lxc/*` (`pve_network_receive_bytes`, `pve_network_transmit_bytes`) |
| Opslag | `pve_disk_usage_bytes`, `pve_disk_size_bytes`, `pve_storage_info` |
| HA | `pve_ha_state` |
| Back-updekking | `pve_not_backed_up_total` (de gasten die geen back-upjob dekt; één serie op clusterniveau, `id` `cluster/<name>`) en `pve_not_backed_up_info` (één serie per niet-gedekte gast, met zijn `id`). Gedekt betekent dat minstens één job de gast selecteert: of back-ups onlangs zijn gedraaid of zijn gelukt, stelt de exporter niet beschikbaar. |
| Starten bij opstarten | `pve_onboot_status`, één serie per gast: 1 als de gast is ingesteld om bij het opstarten te starten. **Guest Down** waarschuwt alleen voor deze gasten. |
| Replicatie | `pve_replication_failed_syncs`, `pve_replication_duration_seconds`, `pve_replication_last_sync_timestamp_seconds`, `pve_replication_last_try_timestamp_seconds`, `pve_replication_next_sync_timestamp_seconds`, `pve_replication_info`, per opslagreplicatiejob. Hun label `id` is de job-ID (zoals `100-0`), geen resource. |

Monitorcriteria en attribuutfilters matchen op gelijkheid, niet op een voorvoegsel, dus de processor `transform/pve-identity` van de collector splitst `id` ook op in drie attributen. De ingebouwde Proxmox-waarschuwingssjablonen filteren daarop, dus houd de processor als je de configuratie aanpast:

| Attribuut | Waarden | Voor `qemu/100` |
| --- | --- | --- |
| `pve.scope` | `node`, `guest`, `storage`, `cluster` (`qemu` en `lxc` zijn allebei `guest`) | `guest` |
| `pve.type` | `node`, `qemu`, `lxc`, `storage` | `qemu` |
| `pve.id` | Alles na de eerste `/` van `id` (`pve1`, `100`, `pve1/local`) | `100` |

Het oorspronkelijke label `id` blijft behouden zoals het is.

## Als een node uitvalt

De agent leest het hele cluster via de API van één node: die van `PVE_HOST`, zolang die antwoordt. Elke 15 seconden controleert zijn container `oneuptime-pve-api-failover` die node, en als de API ervan niet meer antwoordt, leest de collector het cluster uit de volgende node in `PVE_NODES` die antwoordt, totdat `PVE_HOST` weer antwoordt. Met het API-token in `.env` slaat hij ook een node over die wel antwoordt, maar afgesneden is van het deel van het cluster met quorum: vanuit die node gezien zou elke andere node uitgevallen zijn. De [AI-agent](#ai-agent) doet hetzelfde voor elk van zijn aanroepen. Valt een node uit, dan gaat **Node Offline** voor hem af en blijft de rest van het cluster rapporteren, zonder virtueel IP om in te stellen. `docker logs oneuptime-pve-api-failover` vertelt uit welke node het cluster wordt gelezen, en waarom.

Wat dit niet kan dekken, is de machine waarop de agent draait: valt die uit, dan valt het hele cluster stil en gaat **Cluster Stopped Reporting** af. Draai de agent buiten het cluster, of in een VM die Proxmox HA op een andere node herstart (`ha-manager add vm:<vmid>`, op gedeelde opslag), en draai één agent per cluster: elke agent leest het hele cluster, dus een tweede meldt elke resource twee keer.

## De meldingen van Proxmox VE versturen

pve-exporter zegt welke gasten een back-uptaak bevat, maar niet hoe een back-up is verlopen. Dat zegt Proxmox VE zelf, in zijn meldingen: het resultaat van elke back-uptaak, een geïsoleerde node, een mislukte replicatie, wachtende updates. Op Proxmox VE 8.3 of later sturen twee commando's, als root uitgevoerd op een willekeurige node, elke melding als log van het cluster naar OneUptime, zonder iets te installeren, naast de agent of de native push. De installatiehandleiding van het cluster toont ze met je URL, je sleutel en je clusternaam al ingevuld.

```bash
pvesh create /cluster/notifications/endpoints/webhook --name oneuptime \
  --method post --url 'https://oneuptime.com/otlp/v1/logs' \
  --header "name=Content-Type,value=$(printf %s 'application/json' | base64 -w0)" \
  --header "name=x-oneuptime-token,value=$(printf %s '{{ secrets.token }}' | base64 -w0)" \
  --secret "name=token,value=$(printf %s 'YOUR_TELEMETRY_INGESTION_KEY' | base64 -w0)" \
  --secret "name=cluster,value=$(printf %s 'pve-prod' | base64 -w0)" \
  --body eyJyZXNvdXJjZUxvZ3MiOiBbeyJyZXNvdXJjZSI6IHsiYXR0cmlidXRlcyI6IFt7ImtleSI6ICJwcm94bW94LmNsdXN0ZXIubmFtZSIsICJ2YWx1ZSI6IHsic3RyaW5nVmFsdWUiOiB7eyBqc29uIHNlY3JldHMuY2x1c3RlciB9fSB9IH17eyNpZiBmaWVsZHMuaG9zdG5hbWV9fSwgeyJrZXkiOiAicHJveG1veC5ub2RlLm5hbWUiLCAidmFsdWUiOiB7InN0cmluZ1ZhbHVlIjoge3sganNvbiBmaWVsZHMuaG9zdG5hbWUgfX0gfSB9e3svaWZ9fV19LCAic2NvcGVMb2dzIjogW3sic2NvcGUiOiB7Im5hbWUiOiAicHJveG1veC12ZS1ub3RpZmljYXRpb25zIn0sICJsb2dSZWNvcmRzIjogW3sidGltZVVuaXhOYW5vIjogInt7IHRpbWVzdGFtcCB9fTAwMDAwMDAwMCIsICJib2R5IjogeyJzdHJpbmdWYWx1ZSI6IHt7IGpzb24gbWVzc2FnZSB9fSB9LCAiYXR0cmlidXRlcyI6IFt7ImtleSI6ICJwdmUubm90aWZpY2F0aW9uLnR5cGUiLCAidmFsdWUiOiB7InN0cmluZ1ZhbHVlIjoge3sganNvbiBmaWVsZHMudHlwZSB9fSB9IH0sIHsia2V5IjogInB2ZS5ub3RpZmljYXRpb24uc2V2ZXJpdHkiLCAidmFsdWUiOiB7InN0cmluZ1ZhbHVlIjoge3sganNvbiBzZXZlcml0eSB9fSB9IH0sIHsia2V5IjogInB2ZS5ub3RpZmljYXRpb24udGl0bGUiLCAidmFsdWUiOiB7InN0cmluZ1ZhbHVlIjoge3sganNvbiB0aXRsZSB9fSB9IH17eyNpZiBmaWVsZHMuW2pvYi1pZF19fSwgeyJrZXkiOiAicHZlLm5vdGlmaWNhdGlvbi5qb2JfaWQiLCAidmFsdWUiOiB7InN0cmluZ1ZhbHVlIjoge3sganNvbiBmaWVsZHMuW2pvYi1pZF0gfX0gfSB9e3svaWZ9fV19XX1dfV19 \
  --comment 'Sends this cluster'\''s notifications to OneUptime'
pvesh create /cluster/notifications/matchers --name oneuptime --target oneuptime \
  --comment 'Every notification, to OneUptime'
```

Het eerste commando voegt een webhookdoel toe met de naam `oneuptime`, dat de sleutel en de naam van het cluster in zijn secrets bewaart; het tweede voegt een matcher zonder regels toe, die Proxmox VE leest als elke melding. Gebruik de naam van het cluster zoals OneUptime die toont: de `PROXMOX_CLUSTER_NAME` van de agent, of met de native push de eigen naam van het Proxmox-cluster.

Elke melding komt binnen met deze attributen:

| Attribuut | Waarde |
| --- | --- |
| `pve.notification.type` | `vzdump` (een back-uptaak), `replication`, `fencing`, `package-updates` of `system-mail` |
| `pve.notification.severity` | `info`, `notice`, `warning`, `error` of `unknown` |
| `pve.notification.title` | De titel van de melding |
| `pve.notification.job_id` | De id van de back-uptaak, bij een back-uptaak |
| `proxmox.node.name` | De node die hem verstuurde |

Uit de melding van een back-uptaak legt OneUptime de laatste back-up van elke gast vast: of die slaagde, wanneer die klaar was, hoe groot die was en hoe lang die duurde. De pagina van een gast toont het, de lijst **Gasten** heeft het in de kolom Back-up, het **Overzicht** van het cluster telt de resultaten, en een mislukte blijft onder **Vraagt aandacht** staan tot een latere back-up van die gast slaagt. De waarschuwingen **Backup Job Failed** en **Node Fenced** lezen dezelfde logs.

Om het versturen te stoppen:

```bash
pvesh delete /cluster/notifications/matchers/oneuptime
pvesh delete /cluster/notifications/endpoints/webhook/oneuptime
```

## Optioneel — Proxmox-servicelogs versturen

Standaard stuurt de agent alleen metrics, dus de pagina **Logboeken** van het cluster blijft leeg. De Proxmox VE-services loggen naar de systemd-journal onder acht units: `pveproxy`, `pvedaemon`, `pve-firewall`, `pve-ha-crm`, `pve-ha-lrm`, `pvescheduler`, `pvestatd` en `qmeventd`. De meegeleverde `otel-collector-config.yaml` heeft een uitgecommentarieerde `journald`-receiver voor precies die units, gekoppeld aan een uitgecommentarieerde `logs`-pipeline die `proxmox.cluster.name` stempelt, zodat de logs bij je cluster terechtkomen.

:::steps
### De agent op een node draaien

De journal is per host, dus een externe agent kan hem niet lezen. Dit is de enige opzet die ingaat tegen [Waar je de agent draait](#waar-je-de-agent-draait): om de metricsagent buiten het cluster te houden, draai je in plaats daarvan een tweede collector, alleen voor logs, op de node (kopieer de configuratie en verwijder daarna de receiver `prometheus` en de pipeline `metrics`).

### De receiver inschakelen

Haal het commentaar weg bij de receiver `journald` en de pipeline `logs` in `otel-collector-config.yaml`, en bij de journal-volumes in `docker-compose.yml`, zodat de container de journal van de host kan lezen:

```yaml
- /var/log/journal:/var/log/journal:ro
- /etc/machine-id:/etc/machine-id:ro
```

### De collectorimage vervangen

De standaardimage `otel/opentelemetry-collector-contrib` is `FROM scratch` gebouwd: hij heeft geen `journalctl`, dat de journald-receiver uitvoert, en draait als een gebruiker die de journal niet kan lezen. Bouw deze wrapper en wijs `image:` in `docker-compose.yml` ernaar:

```dockerfile title="Dockerfile"
FROM otel/opentelemetry-collector-contrib:0.167.0 AS otelcol
FROM debian:stable-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends systemd \
    && rm -rf /var/lib/apt/lists/*
COPY --from=otelcol /otelcol-contrib /otelcol-contrib
ENTRYPOINT ["/otelcol-contrib"]
CMD ["--config", "/etc/otelcol-contrib/config.yaml"]
```

Het pakket `systemd` zit er alleen in voor `journalctl`, en deze image draait als root, die de journal kan lezen. Of sla Docker over voor de logs en draai de `.deb` van de `otelcol-contrib`-release op de node zelf, waar `journalctl` al aanwezig is.
:::

Elke node stuurt alleen zijn eigen journal: draai voor servicelogs van elke node de collector voor alleen logs op elke node.

### Alternatief zonder eigen image: filelog op /var/log/syslog

Om de standaardimage te houden, volg je in plaats daarvan syslog. Installeer rsyslog op de node (`apt install rsyslog`; Debian 12 en Proxmox VE 8 en later leveren het niet meer mee), mount de map `/var/log` in de container (`- /var/log:/var/log:ro`; de map, niet het bestand, zodat logrotatie geen verouderd bestand vasthoudt), en gebruik een `filelog`-receiver in plaats van de journald-receiver:

```yaml
receivers:
  filelog:
    include:
      - /var/log/syslog
    start_at: end
```

Je verliest het filter per unit (syslog bevat alles, niet alleen de acht services), en de gebruiker van de standaardimage moet het bestand kunnen lezen. Koppel hem aan dezelfde uitgecommentarieerde `logs`-pipeline (`receivers: [filelog]`).

## Alternatief zonder installatie: native OpenTelemetry-push van Proxmox VE 9+

Proxmox VE 9.0 en later leveren een OpenTelemetry-metricserver mee die node-, gast- en opslagmetrics naar elk OTLP/HTTP-endpoint pusht, zonder agent of exporter om te installeren. Ga in de Proxmox-webinterface naar *Datacenter → Metric Server → Add → OpenTelemetry* en vul in:

| Veld | Waarde |
| --- | --- |
| Server | Je OneUptime-host, zoals `oneuptime.com`, of je zelf-gehoste host |
| Port | `443` |
| Protocol | `https` |
| Path | `/otlp/v1/metrics` |
| Headers | `{"x-oneuptime-token": "YOUR_TELEMETRY_INGESTION_TOKEN"}` |

Voeg hem één keer toe: elke node van het cluster pusht zijn eigen metrics. OneUptime herkent de push en vertaalt hem naar dezelfde `pve_*`-series die de agent stuurt, dus:

- het cluster registreert zich onder de naam van je Proxmox-cluster (een losse node onder zijn nodenaam), en een `proxmox.cluster.name` die je onder *Resource Attributes* instelt, wordt in plaats daarvan gebruikt;
- de pagina's Nodes, Gasten en Opslag, de overzichtsgrafieken, de metriccatalogus en de waarschuwingssjablonen voor CPU, geheugen en opslag werken zoals met de agent;
- de oorspronkelijke series `proxmox_node_*`, `proxmox_vm_*` en `proxmox_storage_*` blijven in [Metrics Explorer](/docs/monitor/metrics-monitor) voor al het andere dat Proxmox VE meldt (load average, swap, pressure stall, verkeer per NIC).

### Als een node niet meer rapporteert

Elke node pusht alleen zijn eigen status, dus een node die uitvalt, kan dat zelf niet melden. De nodes die nog leven, melden het voor hem:

- Ongeveer 2 minuten na zijn laatste melding staat de node op **Offline** op de pagina Nodes. **Laatst gezien** op de eigen pagina van de node houdt het tijdstip van zijn laatste eigen melding vast.
- Na ongeveer 5 minuten gaat **Node Offline** voor hem af. **Cluster Quorum at Risk** telt hem ook als offline; omdat dat sjabloon een volledig venster van 5 minuten aan meldingen nodig heeft, gaat het ongeveer 7–9 minuten nadat de node stil viel af.
- Met zijn volgende rapport is hij weer **Online** en herstelt zijn waarschuwing.

Offline betekent hier dat de node niet meer rapporteert, niet per se dat hij down is. Een node die draait maar waarvan `pvestatd` hangt of is beëindigd, waarvan het clusterbestandssysteem (`pmxcfs`) down is, of waarvan het netwerk naar OneUptime is verbroken, wordt op dezelfde manier gemeld.

Wat dit niet kan dekken:

- Een losse host, of een heel cluster dat in één keer stil valt: er is niemand meer om het te melden, dus er gaat geen waarschuwing per node af. Het cluster wordt in plaats daarvan **Verbinding verbroken**, zoals wanneer de agent stopt.
- Een node die langer dan 7 dagen stil is, wordt niet meer gemeld: zijn waarschuwing wordt opgelost en hij verdwijnt van de pagina Nodes. Een zelf-gehoste OneUptime wijzigt de 7 dagen met `PVE_SILENT_NODE_RETENTION_HOURS`.
- Een node die je uit het cluster haalt, ziet er hetzelfde uit als een uitgevallen node. Gebruik **Node verwijderen** op zijn pagina: hij verdwijnt en zijn waarschuwing wordt opgelost. Anders blijft hij tot 7 dagen Offline.
- De gasten en opslag van de node: alleen de node zelf blijft als Offline staan. Zijn VM's, containers en opslag verdwijnen ongeveer 15 minuten na zijn laatste melding van hun pagina's, en gasten die HA op een andere node herstart, komen terug onder die node.

Na een ingeststoring bij OneUptime wordt een node die net stil is gevallen pas gemeld zodra een van de andere weer 2 minuten heeft gepusht, dus de storing zelf alarmeert nooit voor elke node. Een node die al Offline was, blijft tijdens een korte storing Offline en houdt zijn waarschuwing; na een storing van meer dan 5 minuten wordt hij opnieuw gemeld zodra de andere 2 minuten hebben gepusht.

In [Metrics Explorer](/docs/monitor/metrics-monitor) zijn deze meldingen de punten `pve_up` = 0 met het label `oneuptime.proxmox.inferred` = `not-reporting`, zodat je ze altijd kunt onderscheiden van wat een node over zichzelf zei.

### Wat de native push niet kan

De native push stuurt alleen wat elke node over zichzelf weet, dus een deel van wat de agent verzamelt, heeft geen native tegenhanger:

| Heeft de agent nodig | Waarom |
| --- | --- |
| HA-status | Niet gepusht: het sjabloon **HA Resource in Error State** heeft de agent nodig. |
| Vlag voor opstarten bij boot | Niet gepusht: **Guest Down**, dat alleen alarmeert voor gasten die bij het opstarten moeten starten, heeft de agent nodig. |
| Back-updekking en replicatie | Niet gepusht: **Guest Not Backed Up**, **Backup Running Too Long** en **Replication Failing** hebben de agent nodig. |

Heb je die nodig, draai dan in plaats daarvan de agent, en verwijder de metricserver: beide draaien meldt elke resource twee keer.

Back-upresultaten, geïsoleerde nodes en mislukte replicaties bereiken OneUptime toch: [verstuur de meldingen van Proxmox VE](#de-meldingen-van-proxmox-ve-versturen), wat ook met de native push werkt.

## Meerdere clusters bewaken

Eén agent leest één cluster. Om er meerdere vanaf dezelfde machine te bewaken, installeer je elk in een eigen map, met een eigen `.env` en eigen containernamen, want twee containers kunnen geen naam delen:

```bash
INSTALL_DIR=/opt/oneuptime-proxmox-agent-cluster2 bash install.sh
```

Het script noemt de containers van de agent naar de map: `oneuptime-proxmox-agent-cluster2`, `oneuptime-pve-api-failover-cluster2`, `oneuptime-pve-exporter-cluster2` en `oneuptime-proxmox-ai-agent-cluster2`. Om ze zelf te kiezen, stel je `PROXMOX_AGENT_CONTAINER_NAME` en de andere uit de tabel hierboven in wanneer je het uitvoert. Het bewaart de namen in de `.env` van die agent, dus als je het script opnieuw uitvoert om de agent te upgraden, blijven de namen behouden, en een agent waarvan je de `container_name` ooit in `docker-compose.yml` hebt bewerkt, behoudt die naam. Geef elke map een eigen naam: Docker Compose noemt een project alleen naar zijn map, dus het script weigert een map die net zo heet als een map waarin elders al een agent draait. Stel met Docker Compose in plaats daarvan de namen in de `.env` van elke agent in.

De systemd-unit gaat uit van `/opt/oneuptime-proxmox-agent`: sla hem voor een andere map onder een andere naam op, zoals `oneuptime-proxmox-agent-cluster2.service`, en wijzig zijn `WorkingDirectory`. Geef de map met `-d` door aan het diagnosescript.

## Draaien als systemd-service

Installeer de systemd-unit van de agent om hem met de machine te starten en hem te herstarten als hij faalt. De unit gaat ervan uit dat de agent in `/opt/oneuptime-proxmox-agent` staat, waar het installatiescript hem neerzet:

```bash
sudo curl -fsSL https://oneuptime.com/install/proxmox-agent/systemd/oneuptime-proxmox-agent.service -o /etc/systemd/system/oneuptime-proxmox-agent.service
sudo systemctl daemon-reload
sudo systemctl enable --now oneuptime-proxmox-agent
```

## De agent upgraden

De agent meldt de collectorversie die zijn bestanden vastzetten als zijn **Agentversie**. Is die ouder dan de versie die deze OneUptime-release vastzet, dan verschijnt er een waarschuwingsteken naast in het **Overzicht** van het cluster. Selecteer het om deze commando's te zien. Een agent die is geïnstalleerd voordat zijn bestanden een versie meldden, toont er geen tot hij op deze manier is geüpgraded.

De collectorimage is vastgezet in `docker-compose.yml` en de configuratie ervan is een bestand ernaast, dus alleen pullen brengt de agent niet verder. Voer `install.sh` opnieuw uit: het hergebruikt elke waarde in je bestaande `.env` (er wordt niets opnieuw gevraagd), vernieuwt `docker-compose.yml` en `otel-collector-config.yaml` (een bestand dat je hebt bewerkt, wordt bewaard als `<file>.bak.<timestamp>`), pullt de images en maakt de agent opnieuw aan zodat de collector zijn nieuwe configuratie leest. Een `.env` van vóór `PVE_NODES` blijft alleen `PVE_HOST` lezen, en het script noemt de nodes die je eraan moet toevoegen. Een agent die buiten `/opt/oneuptime-proxmox-agent` is geïnstalleerd, heeft zijn map nodig, `INSTALL_DIR=<folder> bash install.sh`, en behoudt zijn containernamen.

```bash
curl -fsSL https://oneuptime.com/install/proxmox-agent -o install.sh
bash install.sh
```

Heb je hem in plaats daarvan met Docker Compose geïnstalleerd? Download in de map van de agent beide bestanden opnieuw (en voer eventuele wijzigingen die je erin had gedaan opnieuw door), pull daarna de images en maak de agent opnieuw aan:

```bash
curl -fsSLO https://oneuptime.com/install/proxmox-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/proxmox-agent/otel-collector-config.yaml
docker compose pull
docker compose up -d --force-recreate
```

## De agent verwijderen

```bash
cd /opt/oneuptime-proxmox-agent
docker compose down
```

Verwijder daarna het API-token onder *Datacenter → Permissions → API Tokens* als je het niet meer nodig hebt.

## AI-agent

De `docker-compose.yml` van de agent draait ook de **Proxmox-AI-agent**, `oneuptime-proxmox-ai-agent` (image `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`). Terwijl OneUptime AI een incident of waarschuwing op dit cluster onderzoekt, voert die er alleen-lezen `pvesh`-commando's mee uit — `pvesh get /cluster/status`, `pvesh get /nodes/pve1/qemu/101/status/current`, `pvesh get /nodes/pve1/tasks --errors 1 --limit 20` — en past, alleen als je het toestaat, correcties toe zoals het starten of herstarten van een gast. Er zit geen `pvesh`-binary in: elk commando wordt precies één aanroep naar de Proxmox VE-API op `PVE_HOST`, met een token uit dezelfde `.env`. Hij registreert zich, net als de collector, als het cluster met de naam `PROXMOX_CLUSTER_NAME`, en verschijnt op de pagina **AI-agent** van het cluster in OneUptime.

- **AI-onderzoeken staan standaard aan.** Zodra de agent verbinding maakt, onderzoekt OneUptime AI er incidenten en waarschuwingen op dit cluster mee, en het **Overzicht** van het cluster toont de status van de agent. Om te stoppen, stel je `ONEUPTIME_AI_INVESTIGATION=false` in waar de agent draait (**Wijzigen** onder **Wat AI mag doen** op de pagina van de AI-agent laat zien hoe), of laat je de agent weg.
- Het API-token is de harde grens. Onderzoeken gebruiken het PVEAuditor-token van de collector (`PVE_API_TOKEN_ID` / `PVE_API_TOKEN_SECRET`), dat kan lezen en verder niets; draai je je eigen exporter en heb je geen token in `.env`, voeg er dan een toe. Correcties hebben een eigen token van de AI-agent nodig dat gasten aan en uit mag zetten (`VM.PowerMgmt`, bijvoorbeeld de rol `PVEVMUser` op `/vms` of op één pool), ingesteld als `ONEUPTIME_AI_PVE_API_TOKEN_ID` / `ONEUPTIME_AI_PVE_API_TOKEN_SECRET`.
- Hij is alleen-lezen, tenzij je `ONEUPTIME_AI_ALLOW_WRITES=true` instelt; `ONEUPTIME_AI_WRITE_TARGETS` (VMID's zoals `100,101`, en `<node>/<service>` voor nodeservices) beperkt wat een correctie mag aanraken. Draait de agent in een gast van dit cluster, zet de VMID van die gast dan in `ONEUPTIME_AI_PROTECTED_TARGETS`. `ONEUPTIME_AI_FIXES` in dezelfde `.env` bepaalt hoe correcties verlopen — `ask-for-approval` (iemand keurt elke correctie goed), `automatic` of `bypass-approval` — en de pagina van de AI-agent toont het alleen-lezen ([Wat AI mag doen, ingesteld door de agent](/docs/ai/infrastructure-ai-agents#wat-ai-mag-doen-ingesteld-door-de-agent)).
- Net als de exporter verifieert hij het zelfondertekende certificaat van de API niet, tenzij je `PVE_VERIFY_SSL=true` instelt of `PVE_CA_FILE` naar de CA van het cluster wijst (`/etc/pve/pve-root-ca.pem`, in de container gemount).
- Hij draait als UID 1000 zonder capabilities en met een alleen-lezen rootbestandssysteem, en leest nooit `/access`, opent nooit een console en wijzigt nooit configuratie. Verwijder de service `oneuptime-proxmox-ai-agent` uit `docker-compose.yml` als je OneUptime AI niet gebruikt.

Wat hij mag uitvoeren, hoe correcties werken en hoe je problemen oplost: [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents#proxmox-clusters). De README van de agent bevat de exacte `pveum`-commando's voor een token voor correcties.

## Problemen oplossen

:::details Voer eerst het diagnosescript uit
De agent wordt geleverd met een script, [`troubleshoot.sh`](https://oneuptime.com/install/proxmox-agent/troubleshoot.sh), dat de hele keten controleert: de container-runtime, de scrape van de exporter, de clusternaam die op elke metric is gestempeld, de vorm van het token, de eigen metrics van de collector, en of OneUptime de ingestiesleutel accepteert. Die laatste controle is het belangrijkst. OneUptime weigert een onjuiste sleutel met `401` (`422` voor een uitgeschakelde sleutel of een browsersleutel), en de collector behandelt beide als permanent: hij laat de batch vallen en logt één fout `Exporting failed`, die makkelijk over het hoofd wordt gezien terwijl de container gezond blijft. Het script vraagt `GET <url>/otlp/v1/validate` op vanuit het netwerk van de agent voor een direct `200` (geldig) of `401` (ongeldig), en valt op oudere servers terug op `POST /fluentd/v1/logs`.

```bash
curl -fsSL https://oneuptime.com/install/proxmox-agent/troubleshoot.sh -o troubleshoot.sh
bash troubleshoot.sh    # add -d <dir> if you installed outside /opt/oneuptime-proxmox-agent
```

Het eindigt met een oordeel dat de meest waarschijnlijke oorzaak noemt.
:::

:::details Er verschijnt geen cluster in OneUptime
1. Lees de logs van de collector: `docker logs oneuptime-proxmox-agent`. Een `401` bij het exporteren betekent een onjuiste ingestiesleutel; een geweigerde verbinding betekent een onjuiste `ONEUPTIME_URL`.
2. Controleer of de exporter antwoordt. De meegeleverde exporter publiceert zijn poort niet op de host, dus vraag het vanuit zijn netwerk: `docker run --rm --network container:oneuptime-pve-exporter curlimages/curl -s "http://localhost:9221/pve?target=YOUR_PVE_HOST" | head` hoort `pve_*`-regels af te drukken. Vraag het bij je eigen exporter rechtstreeks aan zijn `host:9221`.
3. Controleer of `PROXMOX_CLUSTER_NAME` is ingesteld: het cluster wordt gevonden aan de hand van zijn resource-attribuut `proxmox.cluster.name`.
:::

:::details De exporter geeft 401- of 595-fouten
Het API-token is onjuist of heeft niet de juiste rechten. Controleer de vorm van de token-ID (`user@realm!tokenname`), het secret, en of de rol **PVEAuditor** op pad `/` staat voor het token en voor de gebruiker ervan. De eigen logs van de exporter tonen het antwoord van de API: `docker logs oneuptime-pve-exporter`.
:::

:::details Het cluster toont "API niet leesbaar"
De agent draait, maar heeft het cluster al 15 minuten of langer niet uit de Proxmox VE API gelezen, dus het cluster toont **API niet leesbaar** in plaats van **Verbonden**: het knooppunt waarvan hij leest ligt eruit en geen ander knooppunt in `PVE_NODES` antwoordt, het API-token is ingetrokken of heeft de rol **PVEAuditor** verloren, of de machine van de agent bereikt poort `8006` op geen enkel knooppunt. Zijn pagina's houden wat hij het laatst las. Het diagnosescript hierboven controleert elk van deze oorzaken, en `docker logs oneuptime-pve-api-failover` zegt via welk knooppunt de agent leest en waarom hij de andere heeft overgeslagen.
:::

:::details Alleen nodemetrics, geen gastmetrics
Gastseries (ID's `qemu/*` en `lxc/*`) komen van de clustercollector van de exporter, die de meegeleverde configuratie inschakelt met de scrapeparameter `cluster=1`. Heb je `otel-collector-config.yaml` aangepast, zet de parameter `cluster: ["1"]` dan terug.
:::

:::details Guest Down of Replication Failing gaat voor sommige gasten nooit af
Hun vlaggen voor starten bij opstarten en hun replicatiejobs komen van de node waarop ze draaien, en de agent leest alleen de nodes in `PVE_NODES`. Zet daar het eigen adres van elke node in, zoals `PVE_NODES=[192.168.1.10,192.168.1.11,192.168.1.12]`, en voer `docker compose up -d` uit. Start de collector niet meer nadat je de lijst hebt bewerkt, dan is de lijst haar vierkante haken kwijt. Het diagnosescript controleert elke node in de lijst.
:::

:::details Metrics komen bij het verkeerde cluster terecht
OneUptime registreert een Proxmox-cluster op zijn `proxmox.cluster.name`, die de agent uit `PROXMOX_CLUSTER_NAME` haalt. Die wijzigen na de eerste gegevens maakt een tweede cluster aan in plaats van het eerste te hernoemen.
:::

:::details Met native push staat een node op Offline
Hij rapporteert niet meer: een node die down is, een hangende `pvestatd`, een gestopte `pmxcfs` of een verbroken netwerk naar OneUptime zien er hetzelfde uit. Zijn volgende melding brengt hem terug. Heb je de node uit het cluster gehaald, gebruik dan **Node verwijderen** op zijn pagina; anders blijft hij tot 7 dagen Offline. Zie [Als een node niet meer rapporteert](#als-een-node-niet-meer-rapporteert).
:::

:::details Met native push gaan Guest Down-, HA- of back-upwaarschuwingen nooit af
De native push stuurt geen HA-status, opstarten bij boot, back-updekking of replicatie. [Installeer de agent](#de-agent-installeren) daarvoor, en verwijder de metricserver: beide draaien meldt elke resource twee keer.
:::

:::details Back-upresultaten verschijnen nooit
1. Controleer de release van Proxmox VE: webhookdoelen hebben 8.3 of later nodig (`pveversion`).
2. Controleer of het doel en zijn matcher bestaan: `pvesh get /cluster/notifications/endpoints/webhook` en `pvesh get /cluster/notifications/matchers` tonen allebei `oneuptime`.
3. Stuur een testmelding met `pvesh create /cluster/notifications/targets/oneuptime/test`. Die verschijnt binnen een minuut op de pagina **Logboeken** van het cluster; zo niet, dan klopt de sleutel of de URL in het doel niet.
4. Controleer de naam van het cluster in de secrets van het doel: een naam die OneUptime niet kent, registreert een tweede cluster.
:::

## Volgende stappen

:::cards
- [Proxmox-monitor](/docs/monitor/proxmox-monitor): Waarschuw op nodes, gasten, opslag, HA, back-ups en replicatie.
- [Ceph-agent](/docs/telemetry/ceph): Monitor de Ceph-opslag onder je Proxmox-cluster.
- [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents): Wat de Proxmox-AI-agent mag uitvoeren, en hoe correcties werken.
- [OpenTelemetry-collector op de host](/docs/telemetry/host-otel-collector): Het zicht op OS-niveau op elke node.
:::
