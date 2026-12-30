# VMware-agent

De OneUptime VMware-agent bewaakt VMware vSphere: vCenter Server, ESXi-hosts, virtuele machines, datastores, clusters, resourcepools en vSAN. Het is een standaard OpenTelemetry Collector waarvan de [receiver `vcenter`](https://github.com/open-telemetry/opentelemetry-collector-contrib/tree/main/receiver/vcenterreceiver) de vSphere-API leest met een alleen-lezen gebruiker, elke metric stempelt met de naam van je vCenter en die naar OneUptime stuurt: geen plugin op vCenter en niets binnen de VM's. [VMware-monitors](/docs/monitor/vmware-monitor) waarschuwen op wat er binnenkomt.

:::cards
- [De agent installeren](#de-agent-installeren): Een alleen-lezen gebruiker, daarna het installatiescript, Docker Compose of systemd.
- [Wat de agent verzamelt](#wat-de-agent-verzamelt): Elk vSphere-object, zijn identiteit en zijn metrics.
- [AI-agent](#ai-agent): Laat OneUptime AI het vCenter lezen terwijl het onderzoekt.
- [Problemen oplossen](#problemen-oplossen): Een diagnosescript, en de gebruikelijke problemen.
:::

## Hoe het werkt

Eén agent bewaakt één vSphere-endpoint: een **vCenter Server**, die elk datacenter, elk cluster en elke host dekt die hij beheert, of een **zelfstandige ESXi-host** die door geen vCenter wordt beheerd. Draai één agent per vCenter. De collector doorloopt de hele inventaris één keer per verzameling (standaard elke 2 minuten) en stuurt één resource per object. Hetzelfde Compose-bestand draait ernaast de VMware AI-agent, voor OneUptime AI. Liever geen Docker? Dezelfde collector draait met dezelfde configuratie ook als systemd-service op elke Linux-machine.

```mermaid title="Van vSphere naar OneUptime"
flowchart TB
    vsphere["vCenter Server<br/>of een ESXi-host"]
    collector["Collector,<br/>receiver vcenter"] -->|"leest de inventaris<br/>elke 2 minuten"| vsphere
    collector -->|"OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"onderzoekt een incident<br/>of waarschuwing"| ai["VMware AI-agent"]
    ai -->|"alleen-lezen<br/>govc-commando's"| vsphere
```

Het vCenter registreert zich met zijn eerste gegevens, onder de naam die de agent als `vmware.vcenter.name` op elke metric stempelt. Om een vCenter te bewaken zonder de agent te draaien, zie [VMware zonder agent](/docs/telemetry/vmware-agentless): een van je sondes verzamelt dezelfde gegevens met een alleen-lezen account.

## Voordat je begint

- Docker Engine 20.10 of nieuwer met de Docker Compose v2-plugin, of, om zonder Docker te installeren, een Linux-machine (x86_64 of arm64) met systemd 235 of nieuwer. Hoe dan ook moet de machine vCenter via HTTPS (TCP 443) kunnen bereiken.
- vCenter Server of ESXi 7.0 of nieuwer: de receiver ondersteunt vSphere 7 en 8.
- Een account dat een vSphere-gebruiker kan aanmaken en die een rol kan geven op het bovenste vCenter-object.
- Een ingestiesleutel. Maak er een aan onder **Projectinstellingen → Telemetrie & APM → Ingestiesleutels** en kopieer de waarde.

### Waar je de agent draait

De agent praat via HTTPS met vCenter, dus hij hoeft er niet in de buurt te draaien, en idealiter draait hij niet op de vCenter Server Appliance of in een VM op het cluster dat hij bewaakt: als dat cluster uitvalt, valt je monitoring mee uit. Een kleine beheer-VM op aparte hardware, een monitoringhost of elke machine die Docker draait (of, zonder Docker, elke Linux-machine met systemd) en vCenter op TCP 443 bereikt, is de juiste plek. De optionele syslog-listener vereist ook dat de ESXi-hosts de agent op de syslogpoort bereiken (zie [ESXi-syslog versturen](#optioneel-esxi-syslog-versturen)).

## De agent installeren

:::steps
### De alleen-lezen vSphere-gebruiker aanmaken

De agent leest alleen maar: de inventaris, prestatiecounters en vSAN-statistieken. Geef hem een eigen account met de ingebouwde rol **Read-Only**, nooit een beheerder.

:::tabs
@tab vSphere Client
1. Maak het account aan: open _Menu → Administration → Single Sign On → Users and Groups_, kies het domein `vsphere.local` (of je identiteitsbron), klik op **Add**, noem de gebruiker `oneuptime` en stel een wachtwoord in. De gebruiker is dan `oneuptime@vsphere.local`.
2. Ken de rol toe: selecteer het bovenste object **vCenter Server** in de inventaris _Hosts and Clusters_, open het tabblad **Permissions**, klik op **Add**, kies de gebruiker, zet de rol op **Read-Only** en vink **Propagate to children** aan.
@tab govc
Vanaf een machine met beheerdersreferenties:

```bash
govc sso.user.create -p 'a-strong-password' -R ReadOnly oneuptime
govc permissions.set -principal oneuptime@vsphere.local -role ReadOnly -propagate=true /
```
@tab PowerCLI
Vanuit een sessie die als beheerder met vCenter is verbonden:

```powershell
New-SsoPersonUser -UserName oneuptime -Password 'a-strong-password'
New-VIPermission -Entity (Get-Folder -NoRecursion) -Principal 'VSPHERE.LOCAL\oneuptime' -Role ReadOnly -Propagate:$true
```
@tab ESXi Host Client
Maak voor een zelfstandige ESXi-host (zonder vCenter) de gebruiker aan onder _Host → Manage → Security & Users → Users_ en geef hem de rol Read-Only onder _Host → Manage → Security & Users → Permissions_. Of voer in de shell van de host `esxcli system account add` uit, daarna `esxcli system permission set --id oneuptime --role ReadOnly`.
:::

> [!IMPORTANT]
> Propagatie is het deel dat mensen missen. De receiver doorloopt datacenters, clusters, hosts, VM's, datastores en resourcepools, en elk object dat de gebruiker niet kan zien, wordt stilzwijgend weggelaten. Een rol Read-Only die op het vCenter-object is toegekend _zonder_ propagatie, geeft een inventaris zonder inhoud en een dashboard vol nullen.

### De agent installeren en starten

Elke OneUptime serveert het installatiescript en de bestanden van de agent voor zijn eigen release: de opdrachten hieronder downloaden ze van `https://oneuptime.com`, dus vervang dat adres bij een zelf gehoste OneUptime door je URL. Het installatiescript wordt eerst als `install.sh` opgeslagen, zodat je het kunt lezen voordat je het uitvoert.

:::tabs
@tab install.sh
Download het installatiescript en voer het uit op de machine die de agent gaat hosten:

```bash
curl -fsSL https://oneuptime.com/install/vmware-agent -o install.sh
bash install.sh
```

Het script vraagt om je OneUptime-URL, de ingestiesleutel, een naam voor het vCenter, het vCenter-endpoint en de alleen-lezen referenties (het wachtwoord leest het zonder echo), en of de AI-agent fixes mag toepassen (zo ja, om een eigen vSphere-gebruiker en de VM's die hij nooit mag wijzigen). Het installeert naar `/opt/oneuptime-vmware-agent`, schrijft een met `0600` beschermd `.env`-bestand en start de agent met Docker Compose. Het zet elke waarde tussen aanhalingstekens voor Docker Compose zoals je die typte, zodat een wachtwoord met `$`, `#`, spaties of aanhalingstekens werkt zoals getypt. Het script opnieuw uitvoeren hergebruikt alles in een bestaande `.env` in plaats van opnieuw te vragen; zo [werk je de agent bij](#de-agent-upgraden).
@tab Docker Compose
Download `docker-compose.yml` en `otel-collector-config.yaml` van je OneUptime naar een nieuwe map:

```bash
mkdir oneuptime-vmware-agent && cd oneuptime-vmware-agent
curl -fsSLO https://oneuptime.com/install/vmware-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
```

Maak er een `.env`-bestand naast. Het bevat een wachtwoord, dus houd het privé met `chmod 600 .env`:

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

Een wachtwoord met `$`, `#`, spaties of aanhalingstekens hoort tussen enkele aanhalingstekens (zie [vCenter weigert de aanmelding](#problemen-oplossen)). Start de agent:

```bash
docker compose up -d
```
@tab systemd
De agent heeft geen Docker nodig: hij is één OpenTelemetry Collector-binary en één configuratiebestand. Draai op een Linux-machine (x86_64 of arm64) met systemd 235 of nieuwer (Ubuntu 18.04, Debian 10, RHEL 8 of nieuwer) de release van `otelcol-contrib` die de agent vastzet, met dezelfde `otel-collector-config.yaml`, als systemd-service. De unit die de agent daarvoor meelevert, [`oneuptime-vmware-agent-native.service`](https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent-native.service), draait de collector als een tijdelijke gebruiker zonder rechten, zonder capabilities en zonder iets waarnaar hij kan schrijven.

Download de collector, de configuratie en de unit, en installeer ze naar `/opt/oneuptime-vmware-agent`:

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

De instellingen komen in `/opt/oneuptime-vmware-agent/.env`: dezelfde variabelen als in de `.env` van de Docker-installatie. Het bevat een wachtwoord, dus maak het alleen leesbaar voor root voordat je het opent:

```bash
sudo touch /opt/oneuptime-vmware-agent/.env
sudo chmod 600 /opt/oneuptime-vmware-agent/.env
sudoedit /opt/oneuptime-vmware-agent/.env
```

Zet dit erin:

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

systemd leest dit bestand, geen shell: zet de gebruikersnaam en het wachtwoord tussen dubbele aanhalingstekens, waarbij elke `\` als `\\` en elke `"` als `\"` wordt geschreven — `DOMAIN\user` is `"DOMAIN\\user"` —, terwijl `$`, `#`, `'` en spaties erin gaan zoals ze zijn. Dat is de vorm die elke systemd-versie hetzelfde leest; oudere versies (die van RHEL 8, bijvoorbeeld) laten een backslash zelfs binnen enkele aanhalingstekens vallen. Start daarna de agent en laat hem bij elke boot starten:

```bash
sudo systemctl daemon-reload
sudo systemctl enable oneuptime-vmware-agent
sudo systemctl restart oneuptime-vmware-agent
```

Deze installatie draait alleen de collector: de [AI-agent](#ai-agent) wordt alleen als containerimage geleverd. Draai één agent per vCenter: als je overstapt van de Docker-installatie, voer daar dan eerst `docker compose down` uit, anders komt elke metric twee keer binnen.
:::

### De installatie controleren

Controleer of de agent draait en lees de logs van de collector:

```bash
docker compose ps
docker logs -f oneuptime-vmware-agent
```

Met systemd geïnstalleerd? Controleer dan de service en zijn journal:

```bash
systemctl status oneuptime-vmware-agent --no-pager
sudo journalctl -u oneuptime-vmware-agent -f
```

Zodra de collector is gestart, horen zijn logs deze regel te tonen:

```text
Everything is ready. Begin running and processing data.
```

### Het vCenter in OneUptime vinden

Er wordt niets verstuurd totdat de eerste volledige doorloop van de inventaris klaar is, dus wacht één verzamelinterval (standaard 2 minuten). Open daarna **Producten → Infrastructuur → VMware → Alle vCenters**: het vCenter staat er, met zijn datacenters, clusters, ESXi-hosts, virtuele machines, datastores en resourcepools. Zijn pagina **Topologie** tekent ze allemaal op één kaart en markeert wat aandacht vraagt: zie [Topologie](/docs/telemetry/topology#de-eigen-kaart-van-een-resource-openen). In **Inventaris** is elke VM, ESXi-host, cluster en datastore een item met de naam die vCenter het geeft, en onder de naam staat waar het zich bevindt: bij een VM de host en het cluster, bij een host het cluster en het datacenter.
:::

## Omgevingsvariabelen

Docker Compose leest deze uit de `.env` naast `docker-compose.yml`; de systemd-installatie leest ze uit `/opt/oneuptime-vmware-agent/.env`, en haar unit geeft dezelfde standaardwaarden.

| Variabele | Vereist | Beschrijving |
| --- | --- | --- |
| `ONEUPTIME_URL` | Ja | Je OneUptime-URL, zoals `https://oneuptime.com` of je zelf-gehoste instantie. Gebruik `http://` en de poort als de instantie alleen HTTP spreekt. |
| `ONEUPTIME_INGESTION_KEY` | Ja | De ingestiesleutel uit **Projectinstellingen → Telemetrie & APM → Ingestiesleutels**. |
| `VMWARE_VCENTER_NAME` | Nee | De naam van het vCenter in OneUptime, op elke metric gestempeld als het resource-attribuut `vmware.vcenter.name`. Houd hem stabiel: een latere wijziging registreert een tweede vCenter. Standaard `vmware-vcenter`. |
| `VCENTER_ENDPOINT` | Ja | Het schema en de host van de vCenter Server of van een zelfstandige ESXi-host, **zonder** `/sdk`, zoals `https://vcsa.example.com`. |
| `VCENTER_USERNAME` | Ja | De vSphere-gebruiker met de rol Read-Only, zoals `oneuptime@vsphere.local` (of `DOMAIN\user` voor een Active Directory-identiteitsbron). |
| `VCENTER_PASSWORD` | Ja | Het wachtwoord van die gebruiker. Bevat het `$`, `#`, spaties of aanhalingstekens, zet het dan in de `.env` van de Docker-installatie tussen enkele aanhalingstekens (`install.sh` doet dit voor je), en in die van de systemd-installatie tussen dubbele (zie [Problemen oplossen](#problemen-oplossen)). |
| `VCENTER_INSECURE_SKIP_VERIFY` | Nee | `true` accepteert het standaard zelfondertekende (VMCA-)certificaat van vCenter; `false` laat de TLS-verificatie aan. Standaard `false`. |
| `VCENTER_COLLECTION_INTERVAL` | Nee | Hoe vaak de hele inventaris wordt gelezen. Verhoog het naar `5m` of `10m` voor zeer grote vCenters. Standaard `2m`. |
| `VMWARE_AGENT_CONTAINER_NAME` | Nee | De containernaam van de collector. Standaard `oneuptime-vmware-agent`. De agent van een tweede vCenter op dezelfde machine heeft eigen namen nodig: zie [Meerdere vCenters bewaken](#meerdere-vcenters-bewaken). Het installatiescript noemt de containers van een nieuwe agent naar zijn map, tenzij je ze instelt, en behoudt ze wanneer je het script opnieuw uitvoert. |
| `VMWARE_AI_AGENT_CONTAINER_NAME` | Nee | De containernaam van de AI-agent. Standaard `oneuptime-vmware-ai-agent`, en voor een tweede agent een naam naast die van zijn collector, zoals `oneuptime-vmware-ai-agent-vcenter2`. |

De eigen instellingen van de AI-agent staan onder [AI-agent](#ai-agent).

## Wat de agent verzamelt

Bij elk `VCENTER_COLLECTION_INTERVAL` doorloopt de receiver de hele vSphere-inventaris en stuurt hij één OpenTelemetry-resource per object. De identiteit van elk object zit in zijn **resource-attributen** — `vcenter.datacenter.name`, `vcenter.cluster.name`, `vcenter.host.name`, `vcenter.vm.name` / `vcenter.vm.id`, `vcenter.datastore.name`, `vcenter.resource_pool.name` / `vcenter.resource_pool.inventory_path` — en de agent voegt daar `vmware.vcenter.name` aan toe, zodat OneUptime alles onder je vCenter plaatst:

| vSphere-object | Identiteit (resource-attributen) | Metrics |
| --- | --- | --- |
| Datacenter | `vcenter.datacenter.name` | `vcenter.datacenter.cluster.count`, `vcenter.datacenter.host.count`, `vcenter.datacenter.vm.count`, `vcenter.datacenter.datastore.count`, `vcenter.datacenter.disk.space`, `vcenter.datacenter.cpu.limit`, `vcenter.datacenter.memory.limit` |
| Cluster | + `vcenter.cluster.name` | `vcenter.cluster.cpu.effective`, `vcenter.cluster.cpu.limit`, `vcenter.cluster.memory.effective`, `vcenter.cluster.memory.limit`, `vcenter.cluster.host.count`, `vcenter.cluster.vm.count`, `vcenter.cluster.vm_template.count`, `vcenter.cluster.vsan.*` (doorvoer, operaties, latentie, congesties) |
| ESXi-host | + `vcenter.host.name` (en `vcenter.cluster.name` als de host in een cluster zit) | `vcenter.host.cpu.usage` / `.capacity` / `.utilization` / `.reserved`, `vcenter.host.memory.usage` / `.utilization` / `.capacity`, `vcenter.host.disk.latency.avg` / `.latency.max` / `.throughput`, `vcenter.host.network.usage` / `.throughput` / `.packet.rate` / `.packet.drop.rate` / `.packet.error.rate`, `vcenter.host.vsan.*`, `vcenter.host.alarm.count` |
| Virtuele machine | + `vcenter.host.name`, `vcenter.vm.name`, `vcenter.vm.id` (instance-UUID); `vcenter.resource_pool.*` of `vcenter.virtual_app.*` | `vcenter.vm.disk.usage`, `vcenter.vm.disk.utilization`, `vcenter.vm.memory.usage` / `.utilization` / `.ballooned` / `.swapped` / `.swapped_ssd`; alleen ingeschakelde VM's: `vcenter.vm.cpu.usage`, `vcenter.vm.cpu.readiness`, `vcenter.vm.cpu.utilization`, `vcenter.vm.disk.latency.avg` / `.latency.max` / `.throughput`, `vcenter.vm.network.*`, `vcenter.vm.vsan.*` |
| VM-sjabloon | `vcenter.vm_template.name`, `vcenter.vm_template.id` | alleen `vcenter.vm.disk.usage` |
| Datastore | + `vcenter.datastore.name` | `vcenter.datastore.disk.usage`, `vcenter.datastore.disk.utilization`, `vcenter.datastore.alarm.count` |
| Resourcepool | + `vcenter.resource_pool.name`, `vcenter.resource_pool.inventory_path` | `vcenter.resource_pool.cpu.usage` / `.cpu.shares`, `vcenter.resource_pool.memory.usage` / `.memory.shares` / `.memory.ballooned` / `.memory.swapped` / `.memory.granted` |

Tel- en capaciteitsmetrics waaieren uit over **datapuntattributen**, en precies daarop filter en groepeer je in monitorcriteria:

| Attribuut | Waarden | Gedragen door |
| --- | --- | --- |
| `direction` | `read` / `write` voor schijven, `transmitted` / `received` voor het netwerk | Schijflatentie en -doorvoer, netwerkdoorvoer en pakketsnelheden |
| `disk_state` | `available` / `used` | `vcenter.datastore.disk.usage`, `vcenter.vm.disk.usage`, `vcenter.datacenter.disk.space` |
| `status` | `red` / `yellow` / `green` / `gray` (de algemene status van het object in vSphere) | `vcenter.datacenter.cluster.count` / `.host.count` / `.vm.count` |
| `vcenter.alarm.state` | `red` / `yellow` | `vcenter.host.alarm.count`, `vcenter.datastore.alarm.count` |
| `power_state` | Hosts: `on` / `off` / `standby` / `unknown`; VM's: `on` / `off` / `suspended` / `unknown` | `vcenter.datacenter.host.count` / `.vm.count`, `vcenter.cluster.vm.count` |
| `effective` | `true` / `false` (opgeslagen als strings) | `vcenter.cluster.host.count` |
| `object` | De NIC-, schijf- of vCPU-instantie (zoals `vmnic0`) | Schijf- en netwerkseries per apparaat van hosts en VM's |
| `cpu_reservation_type` | `total` / `used` | `vcenter.host.cpu.reserved` |
| `type` | Geheugen: `guest` / `host` / `overhead`, `private` / `shared`; vSAN: `read` / `write` / `unmap` | Geheugenseries van resourcepools, vSAN-latentie en -operaties |

De eenheden zijn de eigen OTLP-eenheden van de receiver, die OneUptime voor weergave schaalt: `MHz` voor CPU-gebruik en -capaciteit, `%` voor benutting en CPU-ready, `MiBy` voor het geheugen van hosts, VM's en resourcepools, `By` voor het geheugen van clusters en datacenters en alle schijfruimte, `ms` voor de schijflatentie van hosts en VM's, en `us` (microseconden) voor de vSAN-latentie. In monitorcriteria krijgen de identiteitsattributen een prefix `resource.` (`resource.vcenter.host.name`, `resource.vmware.vcenter.name`), terwijl datapuntattributen kaal blijven (`disk_state`, `power_state`, `status`).

OneUptime schrijft ook de swapsnelheden waarop het elke VM en elke resourcepool beoordeelt, `oneuptime.vmware.vm.memory.swap_out.rate` / `.swap_in.rate` en `oneuptime.vmware.resource_pool.memory.swap_out.rate` / `.swap_in.rate`, op basis van wat de receiver stuurt: zie [Geswapt geheugen betekent niet dat er geswapt wordt](#geswapt-geheugen-betekent-niet-dat-er-geswapt-wordt).

`vcenter.host.memory.capacity`, `vcenter.host.alarm.count` en `vcenter.datastore.alarm.count` staan upstream standaard uit; de meegeleverde configuratie zet ze aan. OneUptime deelt door de eerste voor de geheugenbenutting van hosts, en de andere twee zeggen welke hosts en datastores een alarm in vCenter hebben: ze kwamen met versie 0.167.2 van de agent, en een oudere vertelt OneUptime alleen hoeveel hosts van een datacenter een probleem hebben. Een opmerking in `otel-collector-config.yaml` noemt de andere optionele metrics (`vcenter.vm.cpu.time`, `vcenter.vm.memory.granted`, `vcenter.host.memory.active`, `vcenter.host.memory.ballooned`, `vcenter.host.memory.granted`, `vcenter.vm.network.broadcast.packet.rate`, `vcenter.vm.network.multicast.packet.rate`): zet er een van aan op dezelfde manier.

### Aan/uit-status van VM's

De receiver stuurt geen metric voor de aan/uit-status van een VM. Hij stuurt `vcenter.vm.cpu.*` **alleen voor ingeschakelde VM's**, dus leidt OneUptime de status af uit wat er in elke verzameling binnenkwam: een VM die CPU-metrics meldde, is **Powered on**; een die alleen geheugen- en schijfgebruik meldde, is **Uitgeschakeld** (of gepauzeerd: vSphere maakt hier geen onderscheid tussen die twee). VM-sjablonen hebben geen aan/uit-status. Dit leest **een hele verzameling tegelijk**, en daarom heeft het meegeleverde `sending_queue.batch` van de exporter een grote `min_size` en bewust `max_size: 0` (geen limiet): een verzameling die over twee exports is verdeeld, zou de inventaristellingen op nul zetten en VM's "uit" zetten. Houd de batchinstellingen zoals ze geleverd worden.

## Het vCenter in OneUptime

![Het vCenter-overzicht met de aantallen datacenters, clusters, ESXi-hosts, virtuele machines en datastores naast host-CPU, hostgeheugen, datastoregebruik en VM-CPU-ready](/docs/static/images/VMwareVCenterOverview.png)

De pagina **Overzicht** beantwoordt eerst de vraag "is dit vCenter gezond". De kop zegt of er gegevens binnenkomen en hoe het met het vCenter gaat: **Gezond**, **Verminderd** zolang iets een blik nodig heeft, **Ongezond** zolang iets nu iemand nodig heeft, of **Gezondheid onbekend** zolang het vCenter niet verbonden is, omdat zijn laatste melding dan niet meer de waarheid is. De chips tellen de datacenters, de clusters, de ESXi-hosts die vCenter bereikt van het totaal, de ingeschakelde VM's van het totaal, de sjablonen en de datastores, en alle behalve de datacenters openen hun lijst.

Daarna komt **Vraagt aandacht**: alles wat iemand nodig heeft, het dringendste eerst, elk met de reden en één stap van zijn pagina. Een ESXi-host die vCenter niet bereikt, een datastore die voor meer dan 90 % vol is en een VM waarvan de host het geheugen nu uitswapt, zijn kritiek. Een host die voor meer dan 90 % bezet is, een datastore die voor meer dan 80 % vol is, een VM die op een vrije CPU wacht, waarvan de host geheugen terugneemt, of die geswapt geheugen terugleest of er meer dan 1 GiB van houdt, en een cluster met hosts die niet effectief zijn of zonder het geheugen om er een te verliezen, hebben een blik nodig. Wat vCenter zelf over een object meldt, staat er ook bij: zie [Problemen die vCenter meldt](#problemen-die-vcenter-meldt). Elke drempel kan je project wijzigen of uitzetten: zie [Gezondheidsregels](#gezondheidsregels). Als niets aandacht vraagt, is er geen kaart.

Daaronder staan de effectieve hosts, host-CPU en -geheugen gewogen naar capaciteit, de volste datastore en de slechtste CPU-ready-tijd van een VM, met hun grafieken; **ESXi-hosts**, de status en belasting van elke host op één stap van zijn pagina; en de grootste verbruikers.

### Wat de status van een host zegt

vCenter meldt het CPU- en geheugengebruik van een host alleen zolang de host verbonden is en draait, en een draaiende ESXi-host gebruikt altijd geheugen. Een host die helemaal geen gebruik meldt, is dus niet in de lucht, en wat zijn datacenter telt (hosts waarmee vCenter het contact heeft verloren, uitgeschakelde hosts en hosts in stand-by) zegt op welke manier:

| Status | Wanneer |
| --- | --- |
| **Verbonden** | vCenter bereikt hem en hij meldt wat hij gebruikt. Hij heeft een blik nodig zolang zijn CPU of geheugen voor meer dan 90 % bezet is of vCenter er een probleem op meldt. |
| **Reageert niet** | vCenter heeft het contact met hem verloren: hij crashte, verloor stroom of zijn beheernetwerk, of werd losgekoppeld. Kritiek: zijn VM's tonen **Verbinding verbroken** en liggen plat, tenzij vSphere HA ze elders opnieuw heeft gestart. |
| **Uitgeschakeld** | Iemand heeft hem via vCenter uitgeschakeld. Op zich geen probleem. |
| **In stand-by** | vSphere DPM heeft hem in stand-by gezet om stroom te besparen, en wekt hem wanneer het cluster hem nodig heeft. Op zich geen probleem. |
| **Uitgeschakeld of in stand-by** | Hij meldt geen gebruik, en zijn datacenter heeft uitgeschakelde hosts en andere in stand-by. |
| **Geen gebruik gemeld** | Hij meldt geen gebruik, en wat zijn datacenter telt, zegt niet waarom. Hij heeft een blik nodig. |
| **Rapporteert niet** | vCenter heeft hem al meer dan 15 minuten niet gemeld. |

### Problemen die vCenter meldt

vCenter geeft alarmen op hosts, VM's, clusters en datastores, en noemt configuratieproblemen, zoals SSH dat is blijven aanstaan of een cluster dat geen failover kan doen. **Vraagt aandacht** noemt het object en het probleem, de lijst zegt het onder de status van het object met de getroffen objecten bovenaan, en de pagina van het object noemt ze allemaal onder **Problemen in vCenter**. Hoeveel er te zeggen valt, hangt af van wat het vCenter verzamelt:

| Verzameld door | Wat OneUptime zegt |
| --- | --- |
| Een sonde, vanaf versie 19.1.0 | Elk probleem bij naam, of het een alarm of een configuratieprobleem is, kritiek of een waarschuwing, sinds wanneer, en of iemand het in vCenter heeft bevestigd |
| De VMware-agent, vanaf versie 0.167.2 | Hoeveel kritieke alarmen en waarschuwingsalarmen elke host en elke datastore heeft; bij VM's en clusters alleen hoeveel er in een datacenter een kritiek probleem hebben |
| Een oudere agent of sonde | Hoeveel hosts, VM's en clusters in een datacenter een probleem hebben |

Waar OneUptime niet weet welke het zijn, zeggen de lijst en de pagina van het object hoe je erachter komt: upgrade de agent, [laat een sonde het vCenter verzamelen](/docs/telemetry/vmware-agentless), of kijk in de vSphere Client onder _Monitor → Issues and Alarms_. De rol Read-Only is voor dit alles genoeg.

Wat OneUptime al zegt, wordt niet twee keer gezegd: de alarmen van een host die vCenter niet bereikt, de CPU- en geheugenalarmen van een drukke host en het gebruiksalarm van een volle datastore staan alleen onder **Problemen in vCenter**, net als de waarschuwingen van een VM. OneUptime leest alarmen alleen: bevestig of reset ze in vCenter.

### Geswapt geheugen betekent niet dat er geswapt wordt

`vcenter.vm.memory.swapped` is hoeveel van het geheugen van een VM in het swapbestand van zijn host staat. ESXi laat een geswapte pagina daar staan tot de VM die weer aanspreekt, dus een VM kan een paar MiB nog weken geswapt houden nadat de geheugendruk die ze daar zette, voorbij is. Geheugen dat van eerder over is, is op zich geen probleem: een host die nu geheugen uitswapt, wel.

Waar een sonde het vCenter verzamelt, leest die de eigen swapsnelheden van vSphere, `mem.swapoutRate` en `mem.swapinRate`, gemiddeld sinds de vorige verzameling: die vangen ook geheugen op dat tussen twee meldingen is uitgeswapt en teruggelezen. De receiver `vcenter` van de agent stuurt geen swapsnelheid, dus voor een vCenter dat de agent verzamelt, berekent OneUptime de snelheid uit hoe het geswapte geheugen van een VM tussen twee meldingen verandert. De pagina van een VM zegt onder **Swapping nu** welke kant het geheugen op gaat, en waar de snelheid vandaan komt: **Gemeten door vSphere** of **Berekend uit de laatste twee rapporten**. Met de standaardregels:

| Geswapt geheugen van een VM | Wat Vraagt aandacht zegt |
| --- | --- |
| De host swapt het nu uit | Kritiek |
| De VM leest geswapt geheugen sneller dan 1 MiB/s terug | Heeft een blik nodig |
| Blijft gelijk, meer dan 1 GiB | Heeft een blik nodig, als eerder geswapt |
| Blijft gelijk, 1 GiB of minder | Niets |

Een berekende snelheid heeft twee meldingen nodig die minder dan 15 minuten uit elkaar liggen, dus de eerste melding van een VM, of een na een onderbreking, zegt alleen hoeveel er geswapt is. Een resourcepool heeft alleen een blik nodig zolang zijn geheugen wordt uitgeswapt; vSphere heeft geen eigen swapsnelheid voor een pool, dus zijn snelheid wordt altijd berekend.

OneUptime schrijft de snelheid waarop het beoordeelt als eigen metrieken, `oneuptime.vmware.vm.memory.swap_out.rate` en `oneuptime.vmware.resource_pool.memory.swap_out.rate` (en hun `swap_in`-tegenhangers), of nu een sonde of de agent het vCenter verzamelt. De [waarschuwingstemplates](/docs/monitor/vmware-monitor#kant-en-klare-waarschuwingstemplates) **VM Memory Swapping** en **Resource Pool Memory Swapping** lezen ze.

### Gezondheidsregels

Elke drempel hierboven is een regel die je project kan wijzigen: open **Producten → Infrastructuur → VMware**, en daarna **Instellingen → Gezondheidsregels**. De regels gelden voor elk vCenter van het project, tenzij het [eigen regels](#regels-voor-één-vcenter-cluster-host-of-vm) heeft: **Vraagt aandacht**, de pagina van elk object, de kolom Status en de balken van de lijsten, en de Topologie. De tegels van het Overzicht die over hosts of VM's middelen, houden hun eigen drempels. Laat een drempel leeg om zijn regel uit te zetten. Wat geen drempel heeft, wordt altijd getoond: een host die vCenter niet bereikt, een cluster zonder het geheugen om een host te verliezen, en de problemen die vCenter meldt.

| Kaart | Regel | Standaard |
| --- | --- | --- |
| **Drukke ESXi-hosts** | CPU, geheugen | Een waarschuwing boven 90 % voor elk |
| **Volle datastores** | Gebruikte ruimte | Een waarschuwing boven 80 %, kritiek boven 90 % |
| **Swapping van VM's** | Nu uitswappen | Kritiek boven 0 KiB/s: elk uitswappen |
| **Swapping van VM's** | Geswapt geheugen teruglezen | Een waarschuwing boven 1024 KiB/s |
| **Swapping van VM's** | Eerder geswapt, nu geen swapping | Een waarschuwing boven 1024 MiB |
| **Ballooning en CPU Ready van VM's** | Door ballooning teruggenomen geheugen, CPU ready | Een waarschuwing boven 0 MiB (elke ballooning), boven 10 % |
| **Swapping van resourcepools** | Nu uitswappen | Een waarschuwing boven 0 KiB/s: elk uitswappen |

De standaardwaarden zijn de drempels waarbij de [waarschuwingstemplates](/docs/monitor/vmware-monitor#kant-en-klare-waarschuwingstemplates) afgaan: VM Memory Swapping gaat af zolang de host het geheugen van een VM uitswapt, en VM Swapped Memory High bij meer dan 1 GiB dat in het swapbestand is achtergebleven. Een regel wijzigen verandert wat de pagina's markeren, niet je monitors, die hun eigen criteria houden.

**Minimale duur.** Elke kaart kan wachten voordat ze een object markeert: open **Meer velden** op de kaart en stel **Minimale duur (minuten)** in. Een object wordt dan pas gemarkeerd als elke melding over die tijd boven de drempel lag, zodat een host die één melding lang druk is, niet wordt aangemerkt als een host die de hele tijd druk is. Bij 0, de standaardwaarde, telt alleen de laatste melding; de langste wachttijd is 30 minuten. **Vraagt aandacht** zegt bij een regel met een minimale duur sinds wanneer de voorwaarde geldt.

#### Regels voor één vCenter, cluster, host of VM

Onder **Overschrijvingen**, onderaan dezelfde pagina, geeft **Overschrijving toevoegen** één vCenter, cluster, ESXi-host of VM eigen regels: een lab-vCenter dat nooit iemand mag oproepen, of een cluster van batchhosts dat bedoeld is om zwaar belast te draaien. Kies waar ze gelden en daarna de regels die ze wijzigen; elke regel zegt wat hij vervangt. Regels die een overschrijving niet bevat, blijven zoals ze zijn.

Regel voor regel wint de meest specifieke overschrijving: die van een VM boven die van zijn host, die van een host boven die van zijn cluster, die van een cluster boven die van zijn vCenter, en die van een vCenter boven de regels van het project. De regels van een cluster beoordelen ook zijn hosts, hun VM's en zijn resourcepools, en de regels van een host beoordelen zijn VM's; een datastore volgt die van zijn vCenter. Elke rij van **Overschrijvingen** zegt waarvoor ze geldt, in welk vCenter, en wat ze wijzigt. Verwijder er een om het object terug te geven aan de algemenere regels.

### ESXi-hosts

![De pagina Hosts met elke ESXi-host en zijn cluster, datacenter en CPU- en geheugenbenutting](/docs/static/images/VMwareHosts.png)

De lijst **Hosts** geeft de status van elke host, met daaronder waarom hij een blik nodig heeft, en zijn CPU en geheugen, oranje boven 90 %. Selecteer een host om zijn pagina te openen. Die beantwoordt wat de pagina van een host buiten VMware beantwoordt, met wat vCenter over een hypervisor weet:

- **Overzicht**: **Vraagt aandacht** voor de host en de VM's die hij draait; CPU, geheugen, de latentie van de traagste schijf en de netwerkdoorvoer over het tijdsbereik dat u kiest, als tegels en grafieken (sleep over een grafiek om in te zoomen); de open incidenten en waarschuwingen van de host; zijn drukste virtuele machines, met de machines die op een fysieke CPU wachten gemarkeerd; zijn fysieke netwerkadapters en opslagapparaten, met pakketfouten en trage schijven gemarkeerd; welke hostwaarschuwingen aan staan; en de details van de host.
- **Virtuele machines**: de VM's en sjablonen op de host, met hun status, resourcepool, CPU ready, CPU en geheugen.
- **Metrieken**: de CPU-, geheugen-, netwerk- en schijfreeksen van de host als grafieken, per netwerkadapter en opslagapparaat, elk te openen in de metriekenverkenner.
- **Logboeken**: de eigen syslog van de host, zodra hij die verstuurt (zie [ESXi-syslog versturen](#optioneel-esxi-syslog-versturen)). Tot dan geeft het tabblad de opdrachten die deze host, of zijn hele cluster, naar de agent laten wijzen. Een vCenter dat een sonde verzamelt, heeft geen syslog, omdat een sonde die niet ontvangt.

Als vCenter een host niet meer meldt, zegt de pagina dat boven zijn tabbladen, met wanneer vCenter hem voor het laatst meldde. Na 15 minuten zonder melding verlaat de host de inventaris: zijn pagina zegt dat dan, en toont nog steeds zijn eerdere metrieken.

De zes hostwaarschuwingen (een host die niet reageert, CPU- en geheugenverzadiging, hoge schijflatentie, netwerkpakketfouten en verworpen pakketten) bewaken elk alle hosts van de vCenter en gaan af voor elke host die de drempel overschrijdt. De kaart **Hostwaarschuwingen** op de pagina van een host toont welke aan staan, en de knop ervan opent de **Aanbevelingen** van de vCenter met de ontbrekende al geselecteerd: maak ze daar één keer aan, voor alle hosts.

### Virtuele machines

![De pagina Virtuele machines met elke VM en haar host, aan/uit-status, cluster, resourcepool, CPU-ready, CPU en geheugen](/docs/static/images/VMwareVirtualMachines.png)

Uitgeschakelde virtuele machines en sjablonen staan er ook bij. vCenter meldt CPU-counters alleen voor ingeschakelde VM's, dus hun CPU-kolommen tonen N/A in plaats van een misleidende nul.

De pagina van een VM zegt wat die doet (**Actief**, **Uitgeschakeld**, **Sjabloon**, of **Verbinding verbroken** zolang vCenter zijn host niet bereikt) en waar die draait, met zijn host en cluster op één stap. Het **Overzicht** heeft **Vraagt aandacht** voor de VM, zijn CPU, CPU ready, geheugen en schijf, de open incidenten en waarschuwingen van de VM, welke van de acht VM-waarschuwingen aan staan, en zijn details, met hoeveel van zijn geheugen geswapt is en of de host het nu verplaatst (**Swapping nu**). **Metrieken** heeft zijn grafieken.

### Datastores

![De pagina Datastores met elke datastore en zijn gebruikte en totale capaciteit en een benuttingsbalk](/docs/static/images/VMwareDatastores.png)

De pagina van een datastore zegt hoe vol hij is, rood boven 90 % en oranje boven 80 %, hoeveel er vrij is en, zolang hij groeit, hoeveel dagen er over zijn tot hij vol is. Hij toont de open incidenten en waarschuwingen van de datastore, en welke van zijn twee capaciteitswaarschuwingen aan staan.

### Clusters

De pagina van een cluster zegt of het **Gezond**, **Verminderd** of **Ongezond** is: hoeveel van zijn hosts effectief zijn, hoeveel van zijn effectieve CPU en geheugen zijn hosts gebruiken, en of zijn andere hosts de VM's van zijn grootste host zouden kunnen overnemen (**Uitval van een host**). Zijn **Vraagt aandacht** omvat zijn hosts en hun VM's, zijn tabbladen **ESXi-hosts** en **Virtuele machines** tonen ze, en **Clusterwaarschuwingen** toont welke van zijn drie waarschuwingen aan staan.

Een pagina waarvan de gegevens niet gelezen kunnen worden, zegt dat, met **Opnieuw proberen**, en een lijst zegt het in zijn tabel, met **Vernieuwen**.

## Optioneel — ESXi-syslog versturen

Standaard stuurt de agent alleen metrics, dus de pagina **Logboeken** van het vCenter blijft leeg. ESXi-hosts (en vCenter zelf) kunnen hun syslog doorsturen naar elke listener, en de meegeleverde `otel-collector-config.yaml` bevat een uitgecommentarieerd receiverpaar `syslog` (TCP en UDP op poort 5514, RFC 3164: het eigen formaat van ESXi), gekoppeld aan een uitgecommentarieerde pipeline `logs` die `vmware.vcenter.name` stempelt, zodat de logs op je vCenter terechtkomen.

:::steps
### De receivers inschakelen

Haal de twee receivers `syslog/*` en de pipeline `logs` in `otel-collector-config.yaml` uit commentaar.

### De poort openen

Haal het blok `ports:` in `docker-compose.yml` uit commentaar, zodat de machine `5514/tcp` en `5514/udp` publiceert, en voer daarna `docker compose up -d` uit. Met systemd is er geen poort te publiceren, omdat de collector op de machine zelf luistert: voer in plaats daarvan `sudo systemctl restart oneuptime-vmware-agent` uit. Open de poort in de firewall van de machine voor het ESXi-beheernetwerk.

### Elke ESXi-host naar de agent laten wijzen

Selecteer in de vSphere Client de host, open _Configure → System → Advanced System Settings_, bewerk `Syslog.global.logHost` en stel het in op `udp://<agent-host>:5514` (of `tcp://<agent-host>:5514`; scheid meerdere doelen met komma's). Sta daarna het uitgaande verkeer toe onder _Configure → System → Firewall → Edit → syslog_. Of, op elke host, met `esxcli`:

```bash
esxcli system syslog config set --loghost='udp://<agent-host>:5514'
esxcli system syslog reload
esxcli network firewall ruleset set --ruleset-id=syslog --enabled=true
```

Met PowerCLI, voor een heel cluster: `Get-VMHost | Get-AdvancedSetting -Name Syslog.global.logHost | Set-AdvancedSetting -Value 'udp://<agent-host>:5514' -Confirm:$false`.
:::

Een syslog-receiver luistert op maar één transport, daarom zijn TCP en UDP twee receivers: laat er een uitgecommentarieerd als je alleen de andere nodig hebt. Beëindig TLS-syslog (`ssl://`) vóór de agent; de receiver zelf spreekt gewoon TCP en UDP. De standaard collectorimage leest syslog zoals het is: er is geen eigen image nodig.

## Het vCenter labelen met projectlabels

Een resource-attribuut dat begint met `oneuptime.label.` wordt een projectlabel op het vCenter: `oneuptime.label.<dimension>=<value>` is het label `<dimension>:<value>`. Voeg de attributen toe aan de processor `resource` in `otel-collector-config.yaml`, naast `vmware.vcenter.name`:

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

De collector leest zijn configuratie alleen bij het starten: voer `docker compose restart oneuptime-vmware-agent` uit, of `sudo systemctl restart oneuptime-vmware-agent` met systemd. Het vCenter toont dan de labels `team:platform` en `env:production`. Labels worden zonder onderscheid tussen hoofd- en kleine letters vergeleken, dus een bestaand label `Production` wordt hergebruikt in plaats van gedupliceerd, en de agent verwijdert nooit een label dat iemand in OneUptime heeft toegevoegd.

## Meerdere vCenters bewaken

Eén agent leest één vCenter. Om er meerdere vanaf dezelfde machine te bewaken, installeer je elk in een eigen map, met een eigen `.env` en eigen containernamen, want twee containers kunnen geen naam delen:

```bash
INSTALL_DIR=/opt/oneuptime-vmware-agent-vcenter2 bash install.sh
```

Het script noemt de containers van de agent naar de map: `oneuptime-vmware-agent-vcenter2` en `oneuptime-vmware-ai-agent-vcenter2`. Om ze zelf te kiezen, stel je `VMWARE_AGENT_CONTAINER_NAME` en `VMWARE_AI_AGENT_CONTAINER_NAME` in wanneer je het uitvoert. Het bewaart de namen in de `.env` van die agent, dus als je het script opnieuw uitvoert om de agent te upgraden, blijven de namen behouden, en een agent waarvan je de `container_name` ooit in `docker-compose.yml` hebt bewerkt, behoudt die naam. Geef elke map een eigen naam: Docker Compose noemt een project alleen naar zijn map, dus het script weigert een map die net zo heet als een map waarin elders al een agent draait. Stel met Docker Compose in plaats daarvan de namen in de `.env` van elke agent in.

De systemd-unit gaat uit van `/opt/oneuptime-vmware-agent`: sla hem voor een andere map onder een andere naam op, zoals `oneuptime-vmware-agent-vcenter2.service`, en wijzig zijn `WorkingDirectory`. Geef de map met `-d` door aan het diagnosescript.

Als de eerste agent de poort voor [syslog](#optioneel-esxi-syslog-versturen) publiceert, publiceer die van de tweede dan op een andere, zoals `5515:5514`, en richt de hosts van dat vCenter erop. De installatie zonder Docker draait geen container: een tweede agent is daar een tweede unit, onder een andere naam opgeslagen, waarvan `EnvironmentFile` en `ExecStart` zijn eigen map noemen en waarvan de collector zijn eigen metrics op een andere poort dan `8890` meldt.

## Draaien als systemd-service

Ook de Docker-installatie kan onder systemd draaien, zodat ze met de machine start en herstart als ze faalt. Haar unit omhult Docker Compose en gaat ervan uit dat de agent in `/opt/oneuptime-vmware-agent` staat, waar het installatiescript hem neerzet:

```bash
sudo curl -fsSL https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent.service -o /etc/systemd/system/oneuptime-vmware-agent.service
sudo systemctl daemon-reload
sudo systemctl enable --now oneuptime-vmware-agent
```

De installatie zonder Docker is al een systemd-service, met een eigen unit.

## De agent upgraden

De agent meldt de collectorversie die zijn bestanden vastzetten als zijn **Agentversie**. Is die ouder dan de versie die deze OneUptime-release vastzet, dan verschijnt er een waarschuwingsteken naast op de pagina **Overzicht** van het vCenter. Selecteer het om deze commando's te zien. Een agent die is geïnstalleerd voordat zijn bestanden een versie meldden, toont er geen tot hij op deze manier is bijgewerkt.

De collector ligt vast in `docker-compose.yml` (of, zonder Docker, via de release die je hebt gedownload) en de configuratie ervan is een bestand ernaast, dus alleen pullen brengt de agent niet verder:

:::tabs
@tab install.sh
Voer `install.sh` opnieuw uit: het hergebruikt elke waarde in je bestaande `.env` (er wordt niets opnieuw gevraagd), vernieuwt `docker-compose.yml` en `otel-collector-config.yaml` en maakt de agent opnieuw aan zodat de collector zijn nieuwe configuratie leest. Een agent die buiten `/opt/oneuptime-vmware-agent` is geïnstalleerd, heeft zijn map nodig, `INSTALL_DIR=<folder> bash install.sh`, en behoudt zijn containernamen.

```bash
curl -fsSL https://oneuptime.com/install/vmware-agent -o install.sh
bash install.sh
```
@tab Docker Compose
Download in de map van de agent beide bestanden opnieuw (en voer eventuele wijzigingen die je erin had gedaan opnieuw door), pull daarna de images en maak de agent opnieuw aan:

```bash
curl -fsSLO https://oneuptime.com/install/vmware-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
docker compose pull
docker compose up -d --force-recreate
```
@tab systemd
Voer de installatiecommando's opnieuw uit: ze downloaden de release die deze OneUptime vastzet met de nieuwste `otel-collector-config.yaml` en unit, en laten je `.env` zoals hij is (voer eventuele wijzigingen aan de configuratie opnieuw door). Herstart daarna de service:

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

## De agent verwijderen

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

Verwijder daarna de machtiging van de gebruiker `oneuptime` in vCenter als je die niet meer nodig hebt, en de eigen gebruiker van de AI-agent als je er een hebt aangemaakt.

## AI-agent

De `docker-compose.yml` van de agent draait ook de **VMware-AI-agent**, `oneuptime-vmware-ai-agent` (image `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`). Terwijl OneUptime AI een incident of waarschuwing op dit vCenter onderzoekt, voert het daarmee alleen-lezen `govc`-commando's uit — `govc vm.info web-01`, `govc events -n 50 /DC/vm/web-01`, `govc metric.sample -n 12 /DC/vm/web-01 cpu.usage.average` — en past het, alleen als je dat toestaat, fixes toe zoals een VM weer inschakelen. Hij registreert zich, net als de collector, als het vCenter met de naam `VMWARE_VCENTER_NAME` en verschijnt in OneUptime op de pagina **AI → AI-agent** van het vCenter.

- **AI-onderzoeken staan standaard aan.** Zodra de agent verbinding maakt, onderzoekt OneUptime AI er incidenten en waarschuwingen op dit vCenter mee, en de pagina **Overzicht** van het vCenter toont de status van de agent. Om te stoppen, stel je `ONEUPTIME_AI_INVESTIGATION=false` in waar de agent draait (**Wijzigen** onder **Wat AI mag doen** op de pagina van de AI-agent laat zien hoe), of laat je de agent weg.
- **De vSphere-rol is de harde grens.** Onderzoeken melden zich aan als de gebruiker **Read-Only** van de collector (`VCENTER_USERNAME` / `VCENTER_PASSWORD`), die kan lezen en verder niets. Fixes hebben een eigen gebruiker van de AI-agent nodig waarvan de rol VM's mag in- en uitschakelen en resetten (`VirtualMachine.Interact.PowerOn`, `PowerOff` en `Reset`), alleen toegekend op de mappen die AI mag fixen en ingesteld als `ONEUPTIME_AI_VCENTER_USERNAME` / `ONEUPTIME_AI_VCENTER_PASSWORD`.
- Hij is **alleen-lezen**, tenzij je `ONEUPTIME_AI_ALLOW_WRITES=true` instelt; `ONEUPTIME_AI_WRITE_TARGETS` (VM- en hostnamen of inventarispaden) beperkt wat een fix mag aanraken. Hij wijzigt nooit de VM die genoemd is naar de host in `VCENTER_ENDPOINT` — normaal de vCenter-appliance — en kent de appliance alleen onder die naam: als `VCENTER_ENDPOINT` een IP-adres is, of de VM van de appliance een andere naam heeft, zet die VM dan in `ONEUPTIME_AI_PROTECTED_TARGETS`, samen met de VM waarop de agent draait. `ONEUPTIME_AI_FIXES` in dezelfde `.env` bepaalt hoe fixes verlopen — `ask-for-approval` (een persoon keurt elke fix goed), `automatic` of `bypass-approval` — en de pagina van de AI-agent toont dit alleen-lezen ([Wat AI mag doen, ingesteld door de agent](/docs/ai/infrastructure-ai-agents#wat-ai-mag-doen-ingesteld-door-de-agent)).
- Om het certificaat van vCenter te verifiëren in plaats van de verificatie over te slaan, koppel je de CA ervan in de container en stel je `VCENTER_CA_FILE` in; bij een vCenter met meerdere datacenters stel je `GOVC_DATACENTER` in.
- Hij draait als UID 1000 zonder capabilities en voert nooit gastbewerkingen, snapshots, `esxcli` of iets uit dat een VM aanmaakt of vernietigt. Verwijder de service `oneuptime-vmware-ai-agent` uit `docker-compose.yml` als je OneUptime AI niet gebruikt.
- De installatie zonder Docker heeft geen AI-agent: die wordt alleen als containerimage geleverd. Om er een toe te voegen, draai je hem met Docker op een machine die vCenter kan bereiken — download `docker-compose.yml`, schrijf er een `.env` naast met de instellingen van `/opt/oneuptime-vmware-agent/.env`, tussen enkele aanhalingstekens zoals Docker Compose ze wil, en start alleen de AI-agent met `docker compose up -d oneuptime-vmware-ai-agent` (niet de collector, die al draait).

Wat hij mag uitvoeren, hoe fixes werken en hoe je hem probleemoplost: [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents#vmware-vcenter). De README van de agent bevat de exacte commando's voor de rol voor fixes.

## Problemen oplossen

:::details Voer eerst het diagnosescript uit
De agent wordt geleverd met een script, [`troubleshoot.sh`](https://oneuptime.com/install/vmware-agent/troubleshoot.sh), dat de hele keten controleert: de container-runtime, of vCenter antwoordt en de referenties accepteert, de vCenter-naam die op elke metric is gestempeld, de vorm van het token, de eigen metrics van de collector, en of OneUptime de ingestiesleutel accepteert. Die laatste controle is het belangrijkst. OneUptime weigert een onjuiste sleutel met `401` (`422` voor een uitgeschakelde sleutel of een browsersleutel), en de collector behandelt beide als permanent: hij laat de batch vallen en logt één fout `Exporting failed`, die makkelijk over het hoofd wordt gezien terwijl de container gezond blijft. Het script vraagt `GET <url>/otlp/v1/validate` op vanuit het netwerk van de agent voor een direct `200` (geldig) of `401` (ongeldig), valt op oudere servers terug op `POST /fluentd/v1/logs` en vraagt `<VCENTER_ENDPOINT>/sdk/vimServiceVersions.xml` op dezelfde manier op, zodat DNS-, firewall- en TLS-fouten precies zo verschijnen als de collector ze tegenkomt.

```bash
curl -fsSL https://oneuptime.com/install/vmware-agent/troubleshoot.sh -o troubleshoot.sh
bash troubleshoot.sh    # add -d <dir> if you installed outside /opt/oneuptime-vmware-agent
```

Het eindigt met een oordeel dat de meest waarschijnlijke oorzaak noemt.
:::

:::details Geïnstalleerd zonder Docker
Het diagnosescript heeft Docker nodig. Zonder Docker draait de collector op de machine zelf, dus controleer dezelfde keten rechtstreeks: de service en zijn log, de API van vCenter via het netwerkpad van de collector zelf, of OneUptime de ingestiesleutel accepteert (`"valid":true` met `"keyType":"Server"`) en de eigen counters van de collector, die hij serveert op `127.0.0.1:8890` in plaats van `8888`, zodat hij naast een andere collector kan draaien:

```bash
systemctl status oneuptime-vmware-agent --no-pager
sudo journalctl -u oneuptime-vmware-agent -n 100 --no-pager
curl -sk https://<vcenter-host>/sdk/vimServiceVersions.xml
curl -s -H "x-oneuptime-token: <key>" https://<oneuptime-host>/otlp/v1/validate
curl -s http://127.0.0.1:8890/metrics | grep -E 'otelcol_(receiver_accepted|exporter_sent|exporter_send_failed)_metric_points'
```

Het log leest als dat van de container, dus de onderstaande items gelden. Een service die blijft herstarten, logt waarom: `Failed with result 'resources'` betekent dat systemd `/opt/oneuptime-vmware-agent/.env` niet kan lezen, en `cannot unmarshal the configuration` of `requires positive value` betekent dat een waarde erin er geen is die de collector accepteert. systemd leest `.env` met eigen regels, en oudere versies (die van RHEL 8, bijvoorbeeld) laten een backslash zelfs binnen enkele aanhalingstekens vallen: zet de gebruikersnaam en het wachtwoord tussen dubbele aanhalingstekens, waarbij elke `\` als `\\` en elke `"` als `\"` wordt geschreven, de ene vorm die elke versie leest zoals hij is getypt. Omdat de collector de CA-opslag van de machine vertrouwt, kun je de TLS-verificatie aan laten: voeg het rootcertificaat van vCenter (de `.0`-bestanden onder `certs/lin/` in `https://<vcenter>/certs/download.zip`) toe aan `/usr/local/share/ca-certificates/` met een `.crt`-naam en voer `update-ca-certificates` uit op Debian en Ubuntu, of aan `/etc/pki/ca-trust/source/anchors/` en voer `update-ca-trust` uit op RHEL; herstart daarna de service.
:::

:::details Er verschijnt geen vCenter in OneUptime
1. Lees de logs van de collector: `docker logs oneuptime-vmware-agent`. Een aanmeldfout (`incorrect user name or password`, `InvalidLogin`) betekent onjuiste referenties, `x509: certificate signed by unknown authority` betekent dat TLS-verificatie aanstaat tegenover een zelfondertekend certificaat, `connection refused` of `no such host` betekent een onjuiste `VCENTER_ENDPOINT`, en een `401` bij het exporteren betekent een onjuiste ingestiesleutel.
2. Controleer of vCenter vanuit het netwerk van de agent antwoordt. De collectorimage heeft geen shell of curl, dus vraag het vanuit een container in zijn netwerk: `docker run --rm --network container:oneuptime-vmware-agent curlimages/curl -sk https://<vcenter-host>/sdk/vimServiceVersions.xml` hoort een XML-document te tonen dat `urn:vim25` noemt.
3. Controleer of `VMWARE_VCENTER_NAME` is ingesteld: het vCenter wordt gevonden via zijn resource-attribuut `vmware.vcenter.name`.
4. Wacht één verzamelinterval: er wordt niets verstuurd totdat de eerste volledige doorloop van de inventaris klaar is.
:::

:::details Het vCenter wordt als verbroken weergegeven
Een vCenter krijgt de status verbroken zodra OneUptime er 15 minuten niets van heeft ontvangen; OneUptime controleert elke 5 minuten, en tijd waarin het zelf geen gegevens ontving, telt niet mee. Controleer of de collector draait, of zijn logs geen exportfouten tonen en of een verzameling binnen `VCENTER_COLLECTION_INTERVAL` klaar is (zie het item over grote inventarissen hieronder). Met zijn volgende gegevens is het vCenter weer verbonden. Een vCenter dat een [sonde](/docs/telemetry/vmware-agentless) minder vaak dan elke 5 minuten verzamelt, krijgt de status verbroken pas als er twee verzamelingen achter elkaar ontbreken.
:::

:::details x509- of TLS-fouten
vCenter-appliances tonen een certificaat dat hun eigen VMCA heeft uitgegeven en dat geen enkele Docker-image vertrouwt. Stel `VCENTER_INSECURE_SKIP_VERIFY=true` in (de praktische keuze op een privé beheernetwerk), of vervang het machinecertificaat van vCenter door een van een CA die de collectorimage vertrouwt. Laat het endpoint **niet** naar een `http://`-URL wijzen: vCenter serveert zijn API alleen via HTTPS.
:::

:::details vCenter weigert de aanmelding (401 of InvalidLogin)
Gebruik de volledige principal — `oneuptime@vsphere.local`, of `DOMAIN\user` / `user@domain.example` voor een Active Directory-identiteitsbron — en controleer hoe het wachtwoord in `.env` is geschreven. Docker Compose v2 expandeert `$VAR`-verwijzingen in waarden zonder aanhalingstekens en met dubbele aanhalingstekens, en leest een spatie gevolgd door `#` als het begin van commentaar, dus een wachtwoord met `$`, `#`, spaties of aanhalingstekens moet tussen enkele aanhalingstekens staan — `VCENTER_PASSWORD='p@ss$word'` —, en dat is wat `install.sh` schrijft. Een wachtwoord dat zelf een enkel aanhalingsteken bevat, gaat tussen dubbele aanhalingstekens, met elke `$` geschreven als `$$` en `"` / `\` geëscaped met een backslash. Een vergrendeld account (te veel mislukte pogingen) weigert ook een correct wachtwoord: controleer _Administration → Single Sign On → Users and Groups_.
:::

:::details Hosts verschijnen, maar geen VM's, datastores of clusters (NoPermission)
De rol Read-Only is toegekend op het vCenter-object zonder **Propagate to children**, of op een smaller object dan de vCenter-root. Objecten die de gebruiker niet kan zien, worden stilzwijgend weggelaten. Herstel de machtiging op het bovenste vCenter-object met propagatie aan; de volgende verzameling vult de inventaris.
:::

:::details Elke VM wordt als uitgeschakeld weergegeven
De aan/uit-status van een VM wordt afgeleid uit `vcenter.vm.cpu.*`-datapunten die in dezelfde verzameling binnenkomen als haar geheugen- en schijfdatapunten (zie [Aan/uit-status van VM's](#aanuit-status-van-vms)). Als je `sending_queue.batch` hebt gewijzigd en een `max_size` ongelijk aan nul hebt ingesteld, wordt een grote inventaris over exports verdeeld en komen de CPU-datapunten in een ander verzoek terecht dan de rest: zet de meegeleverde batchinstellingen terug.
:::

:::details Een host toont Reageert niet of Geen gebruik gemeld
vCenter meldt geen CPU- of geheugengebruik voor de host, dus hij is niet met vCenter verbonden of draait niet (zie [Wat de status van een host zegt](#wat-de-status-van-een-host-zegt)). Bij **Reageert niet** controleer je het out-of-band-beheer van de host (iDRAC, iLO of BMC) op een stroom- of hardwarefout en zijn beheernetwerk, en daarna of vSphere HA zijn VM's opnieuw heeft gestart. **Geen gebruik gemeld** betekent dat zijn datacenter het contact met een host heeft verloren en andere uitgeschakeld of in stand-by heeft, of dat zijn tellingen nog niet zijn aangekomen: de weergave **Hosts and Clusters** van vCenter zegt wat voor deze host geldt.
:::

:::details Grote inventarissen: trage verzamelingen, fouten met vpxd.stats.maxQueryMetrics
Elke verzameling doorloopt de hele inventaris en doet één prestatiequery per batch objecten. Voor vCenters met duizenden VM's:

- Verhoog `VCENTER_COLLECTION_INTERVAL` naar `5m` of `10m`. Een verzameling die langer duurt dan het interval wordt overgeslagen, niet overlapt, dus een te kort interval laat alleen gaten achter.
- De receiver vraagt tot `max_query_metrics: 256` entiteiten per prestatiequery. vCenter begrenst dit met `vpxd.stats.maxQueryMetrics` (standaard 256 in vCenter 7 en 8). Als een beheerder dit heeft verlaagd, logt de collector `The maximum number of performance metrics per query exceeded`: verlaag `max_query_metrics` in `otel-collector-config.yaml` dienovereenkomstig, of verhoog de vCenter-instelling onder _vCenter → Configure → Advanced Settings_.
- Houd het geheugen van de collector in de gaten: de meegeleverde `memory_limiter` staat 512 MiB toe. Als het log zegt dat de limiter gegevens laat vallen, verhoog dan `limit_mib` (en geef de container meer geheugen).
:::

:::details Een zelfstandige ESXi-host bewaken (zonder vCenter)
Laat `VCENTER_ENDPOINT` naar de host zelf wijzen (`https://esxi01.example.com`), met een lokale ESXi-gebruiker die de rol Read-Only heeft. Alles wat één host weet, wordt verzameld: de host, zijn VM's, datastores en resourcepools. Een zelfstandige host heeft geen datacenter- of clusterobject, dus die pagina's blijven leeg, en hij heeft geen vCenter-REST-API, dus het diagnosescript meldt de controle van de referenties als onbeslist (het log van de collector heeft daar het antwoord).
:::

:::details Metrics komen onder het verkeerde vCenter terecht
OneUptime registreert een vCenter aan de hand van zijn `vmware.vcenter.name`, die de agent uit `VMWARE_VCENTER_NAME` haalt. Die na de eerste gegevens wijzigen maakt een tweede vCenter aan in plaats van het eerste te hernoemen.
:::

:::details Metrics versturen zonder de agent
vSphere heeft geen eigen OpenTelemetry-push, dus de agent (of een OpenTelemetry Collector met de receiver `vcenter`) is de weg naar binnen. Draai je al collectors, voeg dan de receiver `vcenter` aan een ervan toe in plaats van deze agent te draaien: kopieer de receiver `vcenter` en de processor `resource` uit de meegeleverde `otel-collector-config.yaml` naar je eigen configuratie. Het resource-attribuut `vmware.vcenter.name` is wat het vCenter in OneUptime registreert, en het verwijderen van `service.name` / `service.instance.id` voorkomt dat de gegevens onder een service worden geplaatst: behoud beide.
:::

## Volgende stappen

:::cards
- [VMware-monitor](/docs/monitor/vmware-monitor): Waarschuw op hosts, VM's, datastores, clusters, datacenters en vSAN.
- [VMware zonder agent](/docs/telemetry/vmware-agentless): Laat in plaats daarvan een sonde het vCenter verzamelen.
- [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents): Wat de VMware AI-agent mag uitvoeren en hoe fixes werken.
- [OpenTelemetry-collector op de host](/docs/telemetry/host-otel-collector): De weergave van het besturingssysteem binnen de VM's, of van de machine van de agent.
:::
